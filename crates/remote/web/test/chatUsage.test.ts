import type { ChatEventMessage, ClaudeLimits } from "@maomi/core";
import { describe, expect, it } from "vitest";
import { applyChatEvent, emptyChatState } from "../src/ui/chatSession.js";
import {
  cacheLevel,
  cacheTimer,
  contextRow,
  resetsText,
  sessionTotals,
  usageLevel,
  usageRows,
} from "../src/ui/chatUsage.js";

const MIN = 60_000;
const NOW = Date.parse("2026-11-26T10:00:00Z");

describe("cacheTimer", () => {
  it("counts down from the turn's end and steps the colour at 30, 15 and 5 minutes", () => {
    const at = NOW;
    const t = (left: number) => cacheTimer(at, 60 * MIN, false, at + (60 - left) * MIN);
    expect(t(57)).toMatchObject({ label: "57m", level: "ok", detail: "57m left" });
    expect(t(30)!.level).toBe("warn");
    expect(t(15)!.level).toBe("hot");
    expect(t(5)!.level).toBe("err");
    expect(t(0)).toMatchObject({
      label: "expired",
      expired: true,
      level: "err",
      detail: "cold · full price",
      fraction: 0,
    });
    expect(t(30)!.fraction).toBeCloseTo(0.5);
  });

  it("shows the full lifetime while Claude works and nothing before a cache was written", () => {
    expect(cacheTimer(NOW - 50 * MIN, 60 * MIN, true, NOW)).toMatchObject({ label: "60m", fraction: 1 });
    expect(cacheTimer(null, 5 * MIN, true, NOW)).toMatchObject({ label: "5m" });
    expect(cacheTimer(NOW, null, false, NOW)).toBeNull();
    expect(cacheTimer(null, 60 * MIN, false, NOW)).toBeNull();
  });

  it("rounds a part minute up so the label never shows 0m while warm", () => {
    expect(cacheTimer(NOW, 5 * MIN, false, NOW + 5 * MIN - 1000)!.label).toBe("1m");
    expect(cacheLevel(31)).toBe("ok");
  });
});

describe("usageRows", () => {
  const limits: ClaudeLimits = {
    fiveHour: { usedPercent: 10, resetsAt: NOW + 2 * 60 * MIN },
    sevenDay: { usedPercent: 50, resetsAt: NOW + 3 * 86_400_000 },
    fableAvailable: true,
    weeklyFable: { usedPercent: 70, resetsAt: NOW + 3 * 86_400_000 },
    source: "statusline",
    updatedAt: NOW,
    stale: false,
  };

  it("prefers the chat's windows, fills the rest from the status line, and orders 5h, 7d, models, others", () => {
    const rows = usageRows(
      {
        seven_day_opus: { id: "seven_day_opus", short: "Opus", label: "Opus 7-day", percent: 20 },
        five_hour: { id: "five_hour", short: "5h", label: "5-hour", percent: 42, resetsAt: NOW + 130 * MIN },
      },
      limits,
      NOW,
    );
    expect(rows.map((r) => [r.id, r.percent, r.folded])).toEqual([
      ["five_hour", 42, true],
      ["seven_day", 50, true],
      ["model:Fable", 70, true],
      ["seven_day_opus", 20, false],
    ]);
    expect(rows[0]!.resets).toBe("resets 2h 10m");
    expect(rows[1]!.resets).toBe("resets Sun");
    expect(rows[2]!.level).toBe("warn");
  });

  it("drops a window whose reset has passed", () => {
    const rows = usageRows(
      { five_hour: { id: "five_hour", short: "5h", label: "5-hour", percent: 99, resetsAt: NOW - 1 } },
      undefined,
      NOW,
    );
    expect(rows).toEqual([]);
  });
});

describe("small helpers", () => {
  it("levels, reset text, context and session totals", () => {
    expect([usageLevel(59), usageLevel(60), usageLevel(85), usageLevel(86), usageLevel(null)]).toEqual([
      "ok",
      "warn",
      "warn",
      "err",
      "ok",
    ]);
    expect(resetsText(NOW + 30_000, NOW)).toBe("resets now");
    expect(resetsText(undefined, NOW)).toBe("");
    expect(contextRow({ tokens: 310_000, maxTokens: 1_000_000, percent: 31 })).toMatchObject({
      level: "ok",
      percent: 31,
    });
    expect(
      sessionTotals(
        [
          {
            model: "m",
            inputTokens: 10,
            outputTokens: 5,
            cacheReadTokens: 80,
            cacheWriteTokens: 10,
            costUsd: 1,
          },
        ],
        1.42,
      ),
    ).toEqual({ tokens: 105, cachePercent: 80, costUsd: 1.42 });
    expect(sessionTotals([], 0)).toBeNull();
  });
});

describe("applyChatEvent usage", () => {
  it("folds rate-limit events and replaces the windows on a full usage read", () => {
    const s = emptyChatState();
    s.chatId = "c-test0001";
    let seq = 0;
    const push = (event: ChatEventMessage["event"]) =>
      applyChatEvent(s, { type: "chatEvent", chatId: "c-test0001", seq: ++seq, event }, NOW);
    push({ kind: "rateLimit", window: "five_hour", status: "allowed", utilization: 0.3 });
    push({ kind: "rateLimit", window: "overage", status: "allowed" });
    expect(Object.keys(s.windows)).toEqual(["five_hour"]);
    expect(s.windows.five_hour!.percent).toBeCloseTo(30);
    push({
      kind: "usage",
      context: { tokens: 1, maxTokens: 10, percent: 10 },
      windows: [{ id: "seven_day", short: "7d", label: "7-day", percent: 61 }],
    });
    expect(Object.keys(s.windows)).toEqual(["seven_day"]);
    expect(s.context?.percent).toBe(10);
    push({ kind: "usage", context: { tokens: 2, maxTokens: 10, percent: 20 } });
    expect(Object.keys(s.windows)).toEqual(["seven_day"]);
    push({
      kind: "turnEnd",
      ok: true,
      subtype: "success",
      durationMs: 1,
      costUsd: 0.5,
      models: [
        {
          model: "m",
          inputTokens: 1,
          outputTokens: 1,
          cacheReadTokens: 0,
          cacheWriteTokens: 0,
          costUsd: 0.5,
        },
      ],
      errors: [],
    });
    expect(s.modelUsage).toHaveLength(1);
  });
});

describe("windows without a value", () => {
  it("keep the value known before, from the chat or the status line", () => {
    const s = emptyChatState();
    s.chatId = "c-test0001";
    let seq = 0;
    const push = (event: ChatEventMessage["event"]) =>
      applyChatEvent(s, { type: "chatEvent", chatId: "c-test0001", seq: ++seq, event }, NOW);
    push({
      kind: "rateLimit",
      window: "five_hour",
      status: "allowed",
      utilization: 0.61,
      resetsAt: 1_900_000_000,
    });
    push({ kind: "rateLimit", window: "five_hour", status: "allowed" });
    expect(s.windows.five_hour!.percent).toBeCloseTo(61);
    expect(s.windows.five_hour!.resetsAt).toBe(1_900_000_000_000);
    push({ kind: "usage", windows: [{ id: "five_hour", short: "5h", label: "5-hour", percent: null }] });
    expect(s.windows.five_hour!.percent).toBeCloseTo(61);

    const limits = {
      fiveHour: { usedPercent: 40, resetsAt: NOW + 3_600_000 },
      fableAvailable: false,
      source: "statusline",
      updatedAt: NOW,
      stale: false,
    } as ClaudeLimits;
    const rows = usageRows(
      { five_hour: { id: "five_hour", short: "5h", label: "5-hour", percent: null } },
      limits,
      NOW,
    );
    expect(rows[0]!.percent).toBe(40);
  });
});
