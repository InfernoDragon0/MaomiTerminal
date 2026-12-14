/**
 * The pairing flow of `crates/remote/PROTOCOL.md` as a small state machine, independent of Vue.
 *
 * `submit(code, name)` posts to `/api/pair`; a right code gives a `pairId` and the machine polls
 * `/api/pair/<pairId>` once a second until the desktop user decides. Phases:
 * `idle` -> `sending` -> `waiting` -> `allowed` | `denied` | `expired`, or `wrong-code` / `rate-limited` / `error` /
 * `bad-code` straight from the post.
 */

export type PairPhase =
  | "idle"
  | "bad-code"
  | "sending"
  | "waiting"
  | "allowed"
  | "denied"
  | "expired"
  | "wrong-code"
  | "rate-limited"
  | "error";

export interface PairState {
  phase: PairPhase;
  message: string;
  /** While waiting: the match words the desktop's Allow prompt shows too. */
  word?: string;
}

export interface PairDeps {
  fetch: (input: string, init?: RequestInit) => Promise<Pick<Response, "ok" | "status" | "json">>;
  pollMs?: number;
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (id: unknown) => void;
  /** Whether this browser is paired (`/api/session`); asked when a poll answers `expired` after an `allowed`. */
  isPaired?: () => Promise<boolean>;
}

export interface PairMachine {
  state(): PairState;
  subscribe(fn: (s: PairState) => void): () => void;
  submit(code: string, name: string): Promise<void>;
  /** Stops polling (the page left the pairing screen). */
  cancel(): void;
}

export const MESSAGES: Record<PairPhase, string> = {
  idle: "",
  "bad-code": "Enter the 6-digit code shown on the desktop.",
  sending: "Sending the code…",
  waiting: "Waiting for approval on the desktop…",
  allowed: "Paired.",
  denied: "The desktop denied this device.",
  expired: "The request expired. Ask for a new code on the desktop.",
  "wrong-code": "That code is wrong, used or expired. Check the code on the desktop.",
  "rate-limited": "Too many tries. Wait a minute and try again.",
  error: "Could not reach the desktop. Check the connection and try again.",
};

export const MAX_NAME = 40;

/** A clean device name: control characters removed, trimmed, at most 40 characters. */
export function cleanDeviceName(name: string): string {
  // eslint-disable-next-line no-control-regex
  return name.replace(/[\u0000-\u001f\u007f-\u009f]/g, "").trim().slice(0, MAX_NAME);
}

/** A readable default for the device name field, from the user agent ("iPhone Safari"). */
export function defaultDeviceName(ua: string): string {
  const device = /iPhone/.test(ua)
    ? "iPhone"
    : /iPad/.test(ua)
      ? "iPad"
      : /Android/.test(ua)
        ? /Mobile/.test(ua)
          ? "Android phone"
          : "Android tablet"
        : /Windows/.test(ua)
          ? "Windows PC"
          : /Macintosh|Mac OS X/.test(ua)
            ? "Mac"
            : /Linux/.test(ua)
              ? "Linux PC"
              : "Browser";
  const browser = /EdgA?\/|Edg\//.test(ua)
    ? "Edge"
    : /OPR\/|Opera/.test(ua)
      ? "Opera"
      : /Firefox\/|FxiOS/.test(ua)
        ? "Firefox"
        : /CriOS|Chrome\//.test(ua)
          ? "Chrome"
          : /Safari\//.test(ua)
            ? "Safari"
            : "";
  return cleanDeviceName(browser ? `${device} ${browser}` : device);
}

/** The 6 digits of a `#pair=<code>` fragment, or `""`. */
export function codeFromHash(hash: string): string {
  const m = /(?:^#|&)pair=(\d{6})(?:&|$)/.exec(hash);
  return m?.[1] ?? "";
}

export function createPairMachine(deps: PairDeps): PairMachine {
  const pollMs = deps.pollMs ?? 1000;
  const setTimer = deps.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
  const clearTimer = deps.clearTimer ?? ((id) => clearTimeout(id as ReturnType<typeof setTimeout>));
  const listeners = new Set<(s: PairState) => void>();
  let current: PairState = { phase: "idle", message: "" };
  let run = 0;
  let timer: unknown = null;

  const set = (phase: PairPhase, word?: string): void => {
    current = word ? { phase, message: MESSAGES[phase], word } : { phase, message: MESSAGES[phase] };
    for (const l of [...listeners]) l(current);
  };

  const stopTimer = (): void => {
    if (timer !== null) clearTimer(timer);
    timer = null;
  };

  async function poll(pairId: string, mine: number, failures: number): Promise<void> {
    if (mine !== run) return;
    let next: PairPhase | null = null;
    let failed = false;
    try {
      const res = await deps.fetch(`/api/pair/${encodeURIComponent(pairId)}`);
      if (mine !== run) return;
      if (!res.ok) failed = true;
      else {
        const body = (await res.json()) as { state?: string };
        if (body.state === "allowed") next = "allowed";
        else if (body.state === "denied") next = "denied";
        else if (body.state === "expired") {
          // Only the first `allowed` answer reaches the browser; a lost one reads as `expired` afterwards.
          next = (await deps.isPaired?.().catch(() => false)) ? "allowed" : "expired";
        } else if (body.state !== "waiting") failed = true;
      }
    } catch {
      failed = true;
    }
    if (mine !== run) return;
    if (next) return set(next);
    if (failed && failures + 1 >= 5) return set("error");
    timer = setTimer(() => {
      timer = null;
      void poll(pairId, mine, failed ? failures + 1 : 0);
    }, pollMs);
  }

  return {
    state: () => current,
    subscribe(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    async submit(code, name) {
      const mine = ++run;
      stopTimer();
      if (!/^\d{6}$/.test(code.trim())) return set("bad-code");
      set("sending");
      try {
        const res = await deps.fetch("/api/pair", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ code: code.trim(), name: cleanDeviceName(name) || "Browser" }),
        });
        if (mine !== run) return;
        if (res.status === 202) {
          const body = (await res.json()) as { pairId?: string; word?: string };
          if (mine !== run) return;
          if (!body.pairId) return set("error");
          set("waiting", typeof body.word === "string" ? body.word : undefined);
          timer = setTimer(() => {
            timer = null;
            void poll(body.pairId!, mine, 0);
          }, pollMs);
        } else if (res.status === 429) set("rate-limited");
        else if (res.status === 403) set("wrong-code");
        else set("error");
      } catch {
        if (mine === run) set("error");
      }
    },
    cancel() {
      run++;
      stopTimer();
    },
  };
}

/** What `/api/session` says; `null` when the desktop could not be reached. */
export interface Session {
  paired: boolean;
  device?: { id: string; name: string };
  /** The desktop's PIN lock wants the PIN before the socket works. */
  locked?: boolean;
  /** This phone has a passkey that unlocks it. */
  passkey?: boolean;
  /** The page is on HTTPS, so a passkey can be set up. */
  passkeySetup?: boolean;
}

export async function fetchSession(fetchFn: PairDeps["fetch"]): Promise<Session | null> {
  try {
    const res = await fetchFn("/api/session");
    if (!res.ok) return null;
    return (await res.json()) as Session;
  } catch {
    return null;
  }
}
