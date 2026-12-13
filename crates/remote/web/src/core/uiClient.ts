/**
 * UI-side protocol client: request/response correlation over a {@link UiEndpoint}. Trimmed from AgentSummary
 * `shared/core/src/uiClient.ts` to `call`, `onMessage`, `ready` and `dispose`; a `link` message that reports a
 * closed socket rejects the calls still waiting.
 */
import type { HostActionArgs, HostActionName, HostActionResult } from "./hostActions.js";
import {
  PROTOCOL_VERSION,
  type HostToUi,
  type ProtocolError,
  type UiEndpoint,
  type UiToHost,
} from "./protocol.js";

export class HostCallError extends Error {
  readonly code: string;
  constructor(error: ProtocolError) {
    super(error.message);
    this.name = "HostCallError";
    this.code = error.code;
  }
}

export interface UiClientOptions {
  /** Reject pending calls after this many ms (default 120 000). */
  timeoutMs?: number;
}

export interface UiClient {
  call<K extends HostActionName>(name: K, ...args: HostActionArgs<K>): Promise<HostActionResult<K>>;
  /** Listen to every host message (including `actionResult`). */
  onMessage(handler: (message: HostToUi) => void): () => void;
  /** Send `ready` (call once, after listeners are attached). */
  ready(): void;
  /** Reject pending calls and detach. */
  dispose(): void;
}

let clientCounter = 0;

export function createUiClient(endpoint: UiEndpoint, options: UiClientOptions = {}): UiClient {
  const timeoutMs = options.timeoutMs ?? 120_000;
  const prefix = `ui-${++clientCounter}-${Math.random().toString(36).slice(2, 7)}`;
  let seq = 0;
  const pending = new Map<
    string,
    { resolve: (v: unknown) => void; reject: (e: Error) => void; timer: ReturnType<typeof setTimeout> }
  >();
  const handlers = new Set<(message: HostToUi) => void>();

  const rejectAll = (code: string, message: string): void => {
    for (const [id, entry] of pending) {
      clearTimeout(entry.timer);
      entry.reject(new HostCallError({ code, message }));
      pending.delete(id);
    }
  };

  const unsubscribe = endpoint.subscribe((message) => {
    if (message.type === "actionResult") {
      const entry = pending.get(message.requestId);
      if (entry) {
        pending.delete(message.requestId);
        clearTimeout(entry.timer);
        if (message.ok) entry.resolve(message.result);
        else entry.reject(new HostCallError(message.error));
      }
    }
    // A closed socket never answers its calls: fail them now instead of after the timeout.
    if (message.type === "link" && message.state !== "open") rejectAll("disconnected", "Connection lost");
    for (const h of handlers) h(message);
  });

  const request = <T>(build: (requestId: string) => UiToHost): Promise<T> => {
    const requestId = `${prefix}-${++seq}`;
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(requestId);
        reject(new HostCallError({ code: "timeout", message: "The desktop did not answer in time" }));
      }, timeoutMs);
      pending.set(requestId, { resolve: resolve as (v: unknown) => void, reject, timer });
      endpoint.post(build(requestId));
    });
  };

  return {
    call<K extends HostActionName>(name: K, ...args: HostActionArgs<K>): Promise<HostActionResult<K>> {
      return request<HostActionResult<K>>(
        (requestId) => ({ type: "action", requestId, action: { name, args } }) as UiToHost,
      );
    },
    onMessage(handler) {
      handlers.add(handler);
      return () => handlers.delete(handler);
    },
    ready() {
      endpoint.post({ type: "ready", protocolVersion: PROTOCOL_VERSION });
    },
    dispose() {
      unsubscribe();
      handlers.clear();
      rejectAll("disposed", "UI client disposed");
    },
  };
}
