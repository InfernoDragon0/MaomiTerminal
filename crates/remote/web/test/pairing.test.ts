import { describe, expect, it } from "vitest";
import {
  cleanDeviceName,
  codeFromHash,
  createPairMachine,
  defaultDeviceName,
  fetchSession,
  type PairDeps,
  type PairPhase,
} from "../src/remote/pairing.js";

type Reply = { status: number; body?: unknown } | Error;

function setup(replies: Record<string, Reply[]>, extra: Partial<PairDeps> = {}) {
  const calls: { url: string; init?: RequestInit }[] = [];
  const timers: { fn: () => void; id: number }[] = [];
  let n = 0;
  const deps: PairDeps = {
    fetch: async (url, init) => {
      calls.push({ url, ...(init ? { init } : {}) });
      const key = url.startsWith("/api/pair/") ? "poll" : url;
      const r = replies[key]?.shift();
      if (!r) throw new Error(`no reply for ${key}`);
      if (r instanceof Error) throw r;
      return { ok: r.status >= 200 && r.status < 300, status: r.status, json: async () => r.body };
    },
    setTimer: (fn) => {
      timers.push({ fn, id: ++n });
      return n;
    },
    clearTimer: (id) => {
      const i = timers.findIndex((t) => t.id === id);
      if (i >= 0) timers.splice(i, 1);
    },
    ...extra,
  };
  const m = createPairMachine(deps);
  const phases: PairPhase[] = [];
  m.subscribe((s) => phases.push(s.phase));
  /** Runs the pending poll timer and lets its fetch settle. */
  const tick = async (): Promise<void> => {
    timers.shift()?.fn();
    await new Promise((r) => setTimeout(r, 0));
  };
  return { m, calls, phases, timers, tick };
}

describe("pairing state machine", () => {
  it("rejects a code that is not 6 digits without calling the server", async () => {
    const { m, calls, phases } = setup({});
    await m.submit("12ab", "Phone");
    expect(phases).toEqual(["bad-code"]);
    expect(calls).toHaveLength(0);
  });

  it("posts code and name, then polls once a second until allowed", async () => {
    const { m, calls, phases, timers, tick } = setup({
      "/api/pair": [{ status: 202, body: { pairId: "abc123" } }],
      poll: [{ status: 200, body: { state: "waiting" } }, { status: 200, body: { state: "allowed" } }],
    });
    await m.submit(" 123456 ", "  My\u0007 phone  ");
    expect(phases).toEqual(["sending", "waiting"]);
    expect(JSON.parse(calls[0]!.init!.body as string)).toEqual({ code: "123456", name: "My phone" });
    expect(calls[0]!.init!.method).toBe("POST");
    expect(timers).toHaveLength(1);
    await tick();
    expect(calls[1]!.url).toBe("/api/pair/abc123");
    expect(m.state().phase).toBe("waiting");
    await tick();
    expect(m.state().phase).toBe("allowed");
    expect(timers).toHaveLength(0);
  });

  it("maps denied and expired", async () => {
    const denied = setup({
      "/api/pair": [{ status: 202, body: { pairId: "a" } }],
      poll: [{ status: 200, body: { state: "denied" } }],
    });
    await denied.m.submit("123456", "x");
    await denied.tick();
    expect(denied.m.state().phase).toBe("denied");

    const expired = setup(
      { "/api/pair": [{ status: 202, body: { pairId: "a" } }], poll: [{ status: 200, body: { state: "expired" } }] },
      { isPaired: async () => false },
    );
    await expired.m.submit("123456", "x");
    await expired.tick();
    expect(expired.m.state().phase).toBe("expired");
  });

  it("reads an expired answer as allowed when the session says this browser is paired", async () => {
    const lost = setup(
      { "/api/pair": [{ status: 202, body: { pairId: "a" } }], poll: [{ status: 200, body: { state: "expired" } }] },
      { isPaired: async () => true },
    );
    await lost.m.submit("123456", "x");
    await lost.tick();
    expect(lost.m.state().phase).toBe("allowed");
  });

  it("maps wrong code, rate limit and server failure of the post", async () => {
    for (const [status, phase] of [
      [403, "wrong-code"],
      [429, "rate-limited"],
      [500, "error"],
    ] as const) {
      const s = setup({ "/api/pair": [{ status }] });
      await s.m.submit("123456", "x");
      expect(s.m.state().phase).toBe(phase);
      expect(s.m.state().message).not.toBe("");
    }
    const net = setup({ "/api/pair": [new Error("offline")] });
    await net.m.submit("123456", "x");
    expect(net.m.state().phase).toBe("error");
  });

  it("gives up after repeated poll failures but rides out one", async () => {
    const s = setup({
      "/api/pair": [{ status: 202, body: { pairId: "a" } }],
      poll: [new Error("x"), { status: 200, body: { state: "waiting" } }, ...Array.from({ length: 5 }, () => new Error("x"))],
    });
    await s.m.submit("123456", "x");
    await s.tick();
    expect(s.m.state().phase).toBe("waiting");
    for (let i = 0; i < 6; i++) await s.tick();
    expect(s.m.state().phase).toBe("error");
  });

  it("cancel stops polling", async () => {
    const s = setup({
      "/api/pair": [{ status: 202, body: { pairId: "a" } }],
      poll: [{ status: 200, body: { state: "waiting" } }],
    });
    await s.m.submit("123456", "x");
    s.m.cancel();
    expect(s.timers).toHaveLength(0);
  });

  it("a new submit replaces the old run", async () => {
    const s = setup({
      "/api/pair": [{ status: 202, body: { pairId: "first" } }, { status: 403 }],
      poll: [],
    });
    await s.m.submit("123456", "x");
    await s.m.submit("654321", "x");
    expect(s.m.state().phase).toBe("wrong-code");
    expect(s.timers).toHaveLength(0);
  });
});

describe("pairing helpers", () => {
  it("names the device from the user agent", () => {
    expect(
      defaultDeviceName("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Version/17.0 Mobile/15E148 Safari/604.1"),
    ).toBe("iPhone Safari");
    expect(defaultDeviceName("Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/120.0 Mobile Safari/537.36")).toBe(
      "Android phone Chrome",
    );
    expect(defaultDeviceName("")).toBe("Browser");
    expect(defaultDeviceName("x".repeat(100) + "Windows").length).toBeLessThanOrEqual(40);
  });

  it("cleans names to 40 characters without control characters", () => {
    expect(cleanDeviceName("a\u0000b\nc")).toBe("abc");
    expect(cleanDeviceName("x".repeat(60))).toHaveLength(40);
  });

  it("reads the code from a #pair= fragment", () => {
    expect(codeFromHash("#pair=123456")).toBe("123456");
    expect(codeFromHash("#a=1&pair=654321")).toBe("654321");
    expect(codeFromHash("#pair=12345")).toBe("");
    expect(codeFromHash("")).toBe("");
  });

  it("reads /api/session", async () => {
    const ok = async () => ({ ok: true, status: 200, json: async () => ({ paired: true, device: { id: "d", name: "n" } }) });
    expect(await fetchSession(ok)).toEqual({ paired: true, device: { id: "d", name: "n" } });
    expect(
      await fetchSession(async () => {
        throw new Error("x");
      }),
    ).toBeNull();
  });
});
