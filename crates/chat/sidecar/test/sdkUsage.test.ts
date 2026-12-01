import { describe, expect, it } from "vitest";
import { ChatHost, type ChatSdkQuery } from "../src/chatHost.js";
import type { ChatEventMessage } from "../src/chatTypes.js";
import { mapContextUsage, mapUsageWindows, rateLimitWindow } from "../src/sdkUsage.js";

describe("mapUsageWindows", () => {
  it("maps the fixed windows and the per-model rows (Fable) with ISO reset times", () => {
    const windows = mapUsageWindows({
      rate_limits_available: true,
      rate_limits: {
        five_hour: { utilization: 42, resets_at: "2026-11-26T12:00:00Z" },
        seven_day: { utilization: 61, resets_at: null },
        seven_day_opus: null,
        seven_day_oauth_apps: { utilization: 3, resets_at: null },
        model_scoped: [
          { display_name: "Fable", utilization: 88, resets_at: "2026-11-28T00:00:00Z" },
          { utilization: 1 },
        ],
      },
    });
    expect(windows).toEqual([
      {
        id: "five_hour",
        short: "5h",
        label: "5-hour",
        percent: 42,
        resetsAt: Date.parse("2026-11-26T12:00:00Z"),
      },
      { id: "seven_day", short: "7d", label: "7-day", percent: 61 },
      {
        id: "model:Fable",
        short: "Fable",
        label: "Fable 7-day",
        percent: 88,
        resetsAt: Date.parse("2026-11-28T00:00:00Z"),
      },
    ]);
  });

  it("gives nothing when plan limits do not apply or the shape is unknown", () => {
    expect(mapUsageWindows({ rate_limits_available: false, rate_limits: null })).toBeUndefined();
    expect(mapUsageWindows("nope")).toBeUndefined();
    expect(
      mapUsageWindows({ rate_limits_available: true, rate_limits: { five_hour: { utilization: null } } }),
    ).toEqual([{ id: "five_hour", short: "5h", label: "5-hour", percent: null }]);
  });
});

describe("mapContextUsage / rateLimitWindow", () => {
  it("reads the context fill", () => {
    expect(mapContextUsage({ totalTokens: 310_000, maxTokens: 1_000_000, percentage: 31 })).toEqual({
      tokens: 310_000,
      maxTokens: 1_000_000,
      percent: 31,
    });
    expect(mapContextUsage({ totalTokens: 5, maxTokens: 0 })).toBeUndefined();
  });

  it("turns an event's 0–1 share into percent and its seconds into ms", () => {
    expect(rateLimitWindow("seven_day", 0.8, 1_800_000_000)).toEqual({
      id: "seven_day",
      short: "7d",
      label: "7-day",
      percent: 80,
      resetsAt: 1_800_000_000_000,
    });
    expect(rateLimitWindow("overage", 0.1)).toBeUndefined();
  });
});

describe("ChatHost usage refresh", () => {
  function setup(query: Partial<ChatSdkQuery>, clock: { now: number }) {
    const posts: ChatEventMessage[] = [];
    let emit: (m: unknown) => void = () => {};
    const host = new ChatHost({
      loadSdk: async () => ({
        query: () => {
          const queue: unknown[] = [];
          let waiter: ((r: IteratorResult<unknown>) => void) | undefined;
          emit = (m) => (waiter ? (waiter({ value: m, done: false }), (waiter = undefined)) : queue.push(m));
          return {
            interrupt: async () => {},
            close: () => waiter?.({ value: undefined, done: true }),
            ...query,
            [Symbol.asyncIterator]: () => ({
              next: () =>
                queue.length
                  ? Promise.resolve({ value: queue.shift(), done: false })
                  : new Promise<IteratorResult<unknown>>((r) => (waiter = r)),
            }),
          } as ChatSdkQuery;
        },
      }),
      claudePath: async () => "/bin/claude",
      post: (m) => posts.push(m),
      allowCwd: () => true,
      env: () => ({}),
      now: () => clock.now,
    });
    return { host, posts, emit: (m: unknown) => emit(m) };
  }
  const result = {
    type: "result",
    subtype: "success",
    session_id: "s1",
    duration_ms: 5,
    total_cost_usd: 0,
    modelUsage: {},
  };
  const settle = () => new Promise((r) => setTimeout(r, 5));
  const usageEvents = (posts: ChatEventMessage[]) =>
    posts.flatMap((p) => (p.event.kind === "usage" ? [p.event] : []));

  it("pushes context and plan windows after a turn, and reads the windows at most once a minute", async () => {
    const clock = { now: 1_000_000 };
    let usageCalls = 0;
    const { host, posts, emit } = setup(
      {
        getContextUsage: async () => ({ totalTokens: 10, maxTokens: 100, percentage: 10 }),
        usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET: async () => {
          usageCalls++;
          return {
            rate_limits_available: true,
            rate_limits: { five_hour: { utilization: 5, resets_at: null } },
          };
        },
      },
      clock,
    );
    await host.start({ cwd: "/w" });
    emit(result);
    await settle();
    emit(result);
    await settle();
    expect(usageCalls).toBe(1);
    const ev = usageEvents(posts);
    expect(ev[0]).toEqual({
      kind: "usage",
      context: { tokens: 10, maxTokens: 100, percent: 10 },
      windows: [{ id: "five_hour", short: "5h", label: "5-hour", percent: 5 }],
    });
    expect(ev[1]).toEqual({ kind: "usage", context: { tokens: 10, maxTokens: 100, percent: 10 } });
    clock.now += 60_000;
    emit(result);
    await settle();
    expect(usageCalls).toBe(2);
  });

  it("keeps going when the SDK lacks the calls or they fail", async () => {
    const { host, posts, emit } = setup(
      {
        getContextUsage: async () => {
          throw new Error("unsupported");
        },
      },
      { now: 0 },
    );
    await host.start({ cwd: "/w" });
    emit(result);
    await settle();
    expect(usageEvents(posts)).toEqual([]);
    expect(posts.some((p) => p.event.kind === "turnEnd")).toBe(true);
  });
});
