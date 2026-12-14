import { describe, expect, it } from "vitest";
import { createUiClient, type HostToUi } from "@maomi/core";
import { createWsEndpoint, defaultBackoff, wsUrl, type SocketLike } from "../src/remote/endpoint.js";

class FakeSocket implements SocketLike {
  readyState = 0;
  sent: unknown[] = [];
  onopen: ((ev: unknown) => void) | null = null;
  onmessage: ((ev: { data: unknown }) => void) | null = null;
  onclose: ((ev: { code: number }) => void) | null = null;
  onerror: ((ev: unknown) => void) | null = null;
  send(data: string): void {
    this.sent.push(JSON.parse(data));
  }
  close(code = 1000): void {
    this.readyState = 3;
    this.onclose?.({ code });
  }
  // test helpers
  open(): void {
    this.readyState = 1;
    this.onopen?.({});
  }
  receive(msg: unknown): void {
    this.onmessage?.({ data: JSON.stringify(msg) });
  }
  drop(code = 1006): void {
    this.readyState = 3;
    this.onclose?.({ code });
  }
}

function setup(extra: { checkSession?: () => Promise<boolean | "locked"> } = {}) {
  const sockets: FakeSocket[] = [];
  const timers: { fn: () => void; ms: number; id: number }[] = [];
  let nextTimer = 1;
  const endpoint = createWsEndpoint({
    url: "ws://host/ws",
    open: () => {
      const s = new FakeSocket();
      sockets.push(s);
      return s;
    },
    setTimer: (fn, ms) => {
      const t = { fn, ms, id: nextTimer++ };
      timers.push(t);
      return t.id;
    },
    clearTimer: (id) => {
      const i = timers.findIndex((t) => t.id === id);
      if (i >= 0) timers.splice(i, 1);
    },
    ...extra,
  });
  const seen: HostToUi[] = [];
  endpoint.subscribe((m) => seen.push(m));
  return { endpoint, sockets, timers, seen };
}

const INIT = {
  type: "init",
  protocolVersion: 1,
  host: { kind: "remote", version: "1", capabilities: [] },
  theme: { skin: "mochi", mode: "dark" },
  remote: { device: { id: "d1", name: "Phone" }, panels: [] },
};

describe("ws endpoint", () => {
  it("sends ready first on open, then delivers init", () => {
    const { endpoint, sockets, seen } = setup();
    endpoint.connect();
    sockets[0]!.open();
    expect(sockets[0]!.sent).toEqual([{ type: "ready", protocolVersion: 1 }]);
    sockets[0]!.receive(INIT);
    expect(seen.map((m) => m.type)).toEqual(["link", "init"]);
    expect(endpoint.connected).toBe(true);
  });

  it("ignores frames that are not JSON or not host messages", () => {
    const { endpoint, sockets, seen } = setup();
    endpoint.connect();
    sockets[0]!.open();
    sockets[0]!.onmessage?.({ data: "not json" });
    sockets[0]!.receive({ type: "nope" });
    sockets[0]!.receive({ nothing: true });
    expect(seen.map((m) => m.type)).toEqual(["link"]);
  });

  it("correlates a call with its actionResult through the client", async () => {
    const { endpoint, sockets } = setup();
    const client = createUiClient(endpoint);
    endpoint.connect();
    sockets[0]!.open();
    const call = client.call("remoteFolders");
    const frame = sockets[0]!.sent[1] as { type: string; requestId: string; action: { name: string; args: unknown[] } };
    expect(frame.type).toBe("action");
    expect(frame.action).toEqual({ name: "remoteFolders", args: [] });
    sockets[0]!.receive({ type: "actionResult", requestId: frame.requestId, ok: true, result: { roots: [] } });
    await expect(call).resolves.toEqual({ roots: [] });
  });

  it("turns an error result into a HostCallError with the server's code", async () => {
    const { endpoint, sockets } = setup();
    const client = createUiClient(endpoint);
    endpoint.connect();
    sockets[0]!.open();
    const call = client.call("remoteOpenPanel", "F:\\x");
    const frame = sockets[0]!.sent[1] as { requestId: string };
    sockets[0]!.receive({
      type: "actionResult",
      requestId: frame.requestId,
      ok: false,
      error: { code: "untrusted", message: "no" },
    });
    await expect(call).rejects.toMatchObject({ code: "untrusted" });
  });

  it("fails calls at once while the socket is down", async () => {
    const { endpoint } = setup();
    const client = createUiClient(endpoint);
    endpoint.connect();
    await expect(client.call("remotePanels")).rejects.toMatchObject({ code: "disconnected" });
  });

  it("rejects calls in flight when the socket drops", async () => {
    const { endpoint, sockets } = setup();
    const client = createUiClient(endpoint);
    endpoint.connect();
    sockets[0]!.open();
    const call = client.call("remotePanels");
    sockets[0]!.drop();
    await expect(call).rejects.toMatchObject({ code: "disconnected" });
  });

  it("reconnects with backoff, sends ready again and resets the backoff on init", () => {
    const { endpoint, sockets, timers, seen } = setup();
    endpoint.connect();
    sockets[0]!.open();
    sockets[0]!.receive(INIT);
    sockets[0]!.drop();
    expect(seen.at(-1)).toEqual({ type: "link", state: "closed" });
    expect(timers).toHaveLength(1);
    expect(timers[0]!.ms).toBe(500);
    timers.shift()!.fn();
    expect(sockets).toHaveLength(2);
    sockets[1]!.drop(); // never opened: no checkSession given, so plain backoff
    expect(timers[0]!.ms).toBe(1000);
    timers.shift()!.fn();
    sockets[2]!.open();
    expect(sockets[2]!.sent).toEqual([{ type: "ready", protocolVersion: 1 }]);
    sockets[2]!.receive(INIT);
    sockets[2]!.drop();
    expect(timers[0]!.ms).toBe(500);
  });

  it("caps the backoff", () => {
    expect(defaultBackoff(0)).toBe(500);
    expect(defaultBackoff(20)).toBe(15_000);
  });

  it("stops for good on close code 4401 and reports revoked", () => {
    const { endpoint, sockets, timers, seen } = setup();
    endpoint.connect();
    sockets[0]!.open();
    sockets[0]!.drop(4401);
    expect(seen.at(-1)).toEqual({ type: "link", state: "revoked" });
    expect(timers).toHaveLength(0);
  });

  it("waits for kick after close code 4409 and reports replaced", () => {
    const { endpoint, sockets, timers, seen } = setup();
    endpoint.connect();
    sockets[0]!.open();
    sockets[0]!.drop(4409);
    expect(seen.at(-1)).toEqual({ type: "link", state: "replaced" });
    expect(timers).toHaveLength(0);
    endpoint.kick();
    expect(sockets).toHaveLength(2);
  });

  it("asks the session when a socket never opened and reports revoked if unpaired", async () => {
    const { endpoint, sockets, timers, seen } = setup({ checkSession: async () => false });
    endpoint.connect();
    sockets[0]!.drop(1006);
    await Promise.resolve();
    await Promise.resolve();
    expect(seen.at(-1)).toEqual({ type: "link", state: "revoked" });
    expect(timers).toHaveLength(0);
  });

  it("keeps retrying when the session is still paired", async () => {
    const { endpoint, sockets, timers } = setup({ checkSession: async () => true });
    endpoint.connect();
    sockets[0]!.drop(1006);
    await Promise.resolve();
    await Promise.resolve();
    expect(timers).toHaveLength(1);
  });

  it("kick reconnects at once and close stops everything", () => {
    const { endpoint, sockets, timers } = setup();
    endpoint.connect();
    sockets[0]!.open();
    sockets[0]!.drop();
    expect(timers).toHaveLength(1);
    endpoint.kick();
    expect(sockets).toHaveLength(2);
    expect(timers).toHaveLength(0);
    sockets[1]!.open();
    endpoint.close();
    expect(sockets[1]!.readyState).toBe(3);
    expect(timers).toHaveLength(0);
  });

  it("builds the socket url from the page origin", () => {
    expect(wsUrl({ protocol: "http:", host: "192.168.1.5:7317" })).toBe("ws://192.168.1.5:7317/ws");
    expect(wsUrl({ protocol: "https:", host: "x.ts.net" })).toBe("wss://x.ts.net/ws");
  });
});
