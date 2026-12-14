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

import { creationOptions, fromB64url, requestOptions, toB64url } from "../src/remote/passkey.js";

describe("passkey options", () => {
  const o = { challenge: "AQID", rpId: "pc.tail0000.ts.net", credentials: ["KioqKg"], user: { id: "ZC0x", name: "Phone" } };

  it("base64url round-trips", () => {
    const bytes = new Uint8Array([0, 251, 255, 62, 63]);
    expect(toB64url(bytes)).toBe("APv_Pj8");
    expect([...fromB64url("APv_Pj8")]).toEqual([...bytes]);
  });

  it("asks for ES256, user verification and no attestation", () => {
    const c = creationOptions(o);
    expect([...new Uint8Array(c.challenge as ArrayBuffer)]).toEqual([1, 2, 3]);
    expect(c.rp.id).toBe("pc.tail0000.ts.net");
    expect(c.pubKeyCredParams).toEqual([{ type: "public-key", alg: -7 }]);
    expect(c.authenticatorSelection?.userVerification).toBe("required");
    expect(c.attestation).toBe("none");
    const r = requestOptions(o);
    expect(r.rpId).toBe("pc.tail0000.ts.net");
    expect(r.allowCredentials).toHaveLength(1);
    expect(r.userVerification).toBe("required");
  });
});

import { preloadOptions, type PasskeyOptions } from "../src/remote/passkey.js";

describe("preloaded challenges", () => {
  const opts = (n: number): PasskeyOptions => ({ challenge: `c${n}`, rpId: "x", credentials: [], user: { id: "", name: "" } });

  it("fetches before the tap, answers each challenge once, and refreshes only when asked", async () => {
    let calls = 0;
    let clock = 0;
    const pre = preloadOptions("unlock", async () => opts(++calls), () => clock);
    expect(calls).toBe(1);
    expect((await pre.take())?.challenge).toBe("c1");
    expect(calls).toBe(1);
    // Taken: the next take fetches again (no background fetch while the first is being answered).
    expect((await pre.take())?.challenge).toBe("c2");
    pre.refresh();
    await Promise.resolve();
    expect((await pre.take())?.challenge).toBe("c3");
    expect(calls).toBe(3);
    // A stale one is fetched again.
    pre.refresh();
    await Promise.resolve();
    clock = 100_000;
    expect((await pre.take())?.challenge).toBe("c5");
  });
});
