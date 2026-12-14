import { describe, expect, it } from "vitest";
import { createWsEndpoint, type SocketLike } from "../src/remote/endpoint.js";
import { unlockMessage } from "../src/remote/lock.js";

class Sock implements SocketLike {
  readyState = 0;
  sent: unknown[] = [];
  onopen: ((ev: unknown) => void) | null = null;
  onmessage: ((ev: { data: unknown }) => void) | null = null;
  onclose: ((ev: { code: number }) => void) | null = null;
  onerror: ((ev: unknown) => void) | null = null;
  send(data: string): void {
    this.sent.push(JSON.parse(data));
  }
  close(): void {}
}

function setup(checkSession?: () => Promise<boolean | "locked">) {
  const sockets: Sock[] = [];
  const timers: unknown[] = [];
  const seen: unknown[] = [];
  const endpoint = createWsEndpoint({
    url: "ws://host/ws",
    open: () => {
      const s = new Sock();
      sockets.push(s);
      return s;
    },
    setTimer: (fn) => timers.push(fn),
    clearTimer: () => {},
    checkSession,
  });
  endpoint.subscribe((m) => seen.push(m));
  return { endpoint, sockets, timers, seen };
}

describe("PIN lock", () => {
  it("a 4423 close reports locked and does not reconnect", () => {
    const { endpoint, sockets, timers, seen } = setup();
    endpoint.connect();
    sockets[0]!.readyState = 1;
    sockets[0]!.onopen?.({});
    sockets[0]!.onclose?.({ code: 4423 });
    expect(seen.at(-1)).toEqual({ type: "link", state: "locked" });
    expect(timers).toHaveLength(0);
    endpoint.kick();
    expect(sockets).toHaveLength(1);
  });

  it("a refused upgrade with a locked session reports locked", async () => {
    const { endpoint, sockets, timers, seen } = setup(async () => "locked");
    endpoint.connect();
    sockets[0]!.onclose?.({ code: 1006 });
    await Promise.resolve();
    await Promise.resolve();
    expect(seen.at(-1)).toEqual({ type: "link", state: "locked" });
    expect(timers).toHaveLength(0);
  });

  it("active() sends a frame only while open", () => {
    const { endpoint, sockets } = setup();
    endpoint.connect();
    endpoint.active();
    expect(sockets[0]!.sent).toEqual([]);
    sockets[0]!.readyState = 1;
    sockets[0]!.onopen?.({});
    endpoint.active();
    expect(sockets[0]!.sent.at(-1)).toEqual({ type: "active" });
  });

  it("unlock answers become a state or a line", () => {
    expect(unlockMessage(204)).toBe("unlocked");
    expect(unlockMessage(401)).toBe("revoked");
    expect(unlockMessage(403, 3)).toBe("Wrong PIN. 3 tries left.");
    expect(unlockMessage(403, 1)).toContain("One try left");
    expect(unlockMessage(500)).toBe("Could not unlock. Try again.");
  });
});
