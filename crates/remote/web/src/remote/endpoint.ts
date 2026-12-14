/**
 * The page's `UiEndpoint`: one WebSocket to `/ws` (see `crates/remote/PROTOCOL.md`).
 *
 * - Sends `ready` first on every open; the server answers `init`.
 * - Reconnects with backoff after a drop. The page starts its chats from an empty state on each new `init`.
 * - Close code 4401 means the token was revoked: no reconnect, subscribers get `link: revoked`.
 * - Close code 4423 means the desktop's PIN lock closed the socket after idle time: no reconnect, subscribers get
 *   `link: locked` and the page asks for the PIN. A locked upgrade (423) never opens; `checkSession` says `locked`.
 * - Close code 4409 means a newer page took over: subscribers get `link: replaced` and only `kick()` reconnects, so
 *   two open pages do not keep taking the desktop from each other.
 *   A socket that never opens gets a code-less close (a 401 on the upgrade looks like any network failure), so the
 *   endpoint asks `checkSession` and reports `revoked` when the desktop no longer knows this browser.
 * - While the socket is down, calls fail at once with `disconnected` instead of waiting for the timeout.
 */
import { PROTOCOL_VERSION, isHostToUi, type HostToUi, type UiEndpoint, type UiToHost } from "@maomi/core";

/** The slice of the browser `WebSocket` the endpoint uses (a test passes a fake). */
export interface SocketLike {
  readonly readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((ev: unknown) => void) | null;
  onmessage: ((ev: { data: unknown }) => void) | null;
  onclose: ((ev: { code: number }) => void) | null;
  onerror: ((ev: unknown) => void) | null;
}

export interface WsEndpointOptions {
  url: string;
  /** Opens a socket (default: the browser's `WebSocket`). */
  open?: (url: string) => SocketLike;
  /** Delay before reconnect attempt `n` (0-based), ms. */
  backoff?: (attempt: number) => number;
  /** Asked when a socket closed without ever opening: `false` = this browser is not paired any more. */
  checkSession?: () => Promise<boolean | "locked">;
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (id: unknown) => void;
}

export interface WsEndpoint extends UiEndpoint {
  /** Opens the socket (once; later drops reconnect by themselves). */
  connect(): void;
  /** Reconnects now when the socket is down (the page came back to the foreground). */
  kick(): void;
  /** Closes for good. */
  close(): void;
  /** Tells the desktop the user is here, so the PIN lock's idle time starts again. */
  active(): void;
  readonly connected: boolean;
}

const OPEN = 1;

export function defaultBackoff(attempt: number): number {
  return Math.min(15_000, 500 * 2 ** attempt);
}

export function createWsEndpoint(options: WsEndpointOptions): WsEndpoint {
  const open = options.open ?? ((url: string) => new WebSocket(url) as unknown as SocketLike);
  const backoff = options.backoff ?? defaultBackoff;
  const setTimer = options.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
  const clearTimer = options.clearTimer ?? ((id) => clearTimeout(id as ReturnType<typeof setTimeout>));
  const handlers = new Set<(m: HostToUi) => void>();

  let socket: SocketLike | null = null;
  let timer: unknown = null;
  let attempt = 0;
  let stopped = true;
  let everOpened = false;

  const emit = (m: HostToUi): void => {
    for (const h of [...handlers]) h(m);
  };

  const scheduleReconnect = (): void => {
    if (stopped || timer !== null) return;
    const wait = backoff(attempt++);
    timer = setTimer(() => {
      timer = null;
      start();
    }, wait);
  };

  function start(): void {
    if (stopped || socket) return;
    let opened = false;
    const ws = open(options.url);
    socket = ws;
    ws.onopen = () => {
      opened = everOpened = true;
      // `ready` goes first; the server answers `init` (the backoff resets then, so a server that accepts and drops
      // at once does not turn into a tight loop).
      ws.send(JSON.stringify({ type: "ready", protocolVersion: PROTOCOL_VERSION }));
      emit({ type: "link", state: "open" });
    };
    ws.onmessage = (ev) => {
      if (typeof ev.data !== "string") return;
      let msg: unknown;
      try {
        msg = JSON.parse(ev.data);
      } catch {
        return;
      }
      if (!isHostToUi(msg)) return;
      if (msg.type === "init") attempt = 0;
      emit(msg);
    };
    ws.onerror = () => {
      // The close event follows and does the work.
    };
    ws.onclose = (ev) => {
      if (socket !== ws) return;
      socket = null;
      if (stopped) return;
      if (ev.code === 4401) {
        stopped = true;
        emit({ type: "link", state: "revoked" });
        return;
      }
      if (ev.code === 4423) {
        stopped = true;
        emit({ type: "link", state: "locked" });
        return;
      }
      if (ev.code === 4409) {
        emit({ type: "link", state: "replaced" });
        return;
      }
      emit({ type: "link", state: "closed" });
      if (!opened && options.checkSession) {
        // Never opened: a 401 on the upgrade looks like any network failure, so ask the HTTP side.
        void options
          .checkSession()
          .then((paired) => {
            if (stopped) return;
            if (paired === "locked") {
              stopped = true;
              emit({ type: "link", state: "locked" });
            } else if (!paired) {
              stopped = true;
              emit({ type: "link", state: "revoked" });
            } else scheduleReconnect();
          })
          .catch(() => scheduleReconnect());
        return;
      }
      scheduleReconnect();
    };
  }

  return {
    post(message: UiToHost) {
      if (socket && socket.readyState === OPEN) {
        socket.send(JSON.stringify(message));
        return;
      }
      // `ready` is sent by the endpoint itself on every open.
      if (message.type === "action") {
        const requestId = message.requestId;
        queueMicrotask(() =>
          emit({
            type: "actionResult",
            requestId,
            ok: false,
            error: { code: "disconnected", message: "Not connected to the desktop" },
          }),
        );
      }
    },
    subscribe(handler) {
      handlers.add(handler);
      return () => handlers.delete(handler);
    },
    connect() {
      if (!stopped) return;
      stopped = false;
      start();
    },
    kick() {
      if (stopped || socket) return;
      if (timer !== null) {
        clearTimer(timer);
        timer = null;
      }
      start();
    },
    close() {
      stopped = true;
      if (timer !== null) clearTimer(timer);
      timer = null;
      const ws = socket;
      socket = null;
      if (ws) {
        ws.onclose = null;
        ws.close(1000);
      }
    },
    active() {
      if (socket && socket.readyState === OPEN) socket.send(JSON.stringify({ type: "active" }));
    },
    get connected() {
      return !!socket && socket.readyState === OPEN && everOpened;
    },
  };
}

/** `ws://<host>/ws` for the page's own origin. */
export function wsUrl(loc: { protocol: string; host: string }): string {
  return `${loc.protocol === "https:" ? "wss" : "ws"}://${loc.host}/ws`;
}
