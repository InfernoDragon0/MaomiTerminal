import { describe, expect, it, vi } from "vitest";
import { createApp, createSSRApp, defineComponent, effectScope, h, nextTick } from "vue";
import { provideChatImages } from "../src/ui/chatSession.js";
import { renderToString } from "vue/server-renderer";
import ChatTimeline from "../src/ui/components/ChatTimeline.vue";
import type { UiClient } from "../src/ui/protocol.js";
import { MAOMI_CLIENT, MAOMI_STATE } from "../src/ui/state.js";
import { useTranscriptPages } from "../src/ui/transcriptPages.js";
import type {
  TranscriptAssistantEntry,
  TranscriptEntry,
  TranscriptNoticeEntry,
  TranscriptSubagentEntry,
  TranscriptThinkingEntry,
  TranscriptToolEntry,
  TranscriptUserEntry,
} from "@maomi/core";
import {
  buildTimeline,
  lastExchanges,
  turnBlocks,
  workSummary,
  formatBytes,
  gapLabel,
  isLaunchAck,
  isPicked,
  liveToolIds,
  mergeNewest,
  newestAt,
  normalizeEntries,
  prependOlder,
  returnedText,
  type TimelineRow,
} from "../src/ui/chatTimeline.js";

const T0 = new Date(2026, 9, 14, 13, 48, 0).getTime();
const min = (n: number) => T0 + n * 60_000;
const ref = { offset: 0, block: 0, part: "content" as const };

const user = (key: string, at: number, text = "do it"): TranscriptUserEntry => ({
  kind: "user",
  key,
  at,
  text,
  truncated: false,
});
const reply = (key: string, at: number, text = "done"): TranscriptAssistantEntry => ({
  kind: "assistant",
  key,
  at,
  text,
  truncated: false,
});
const think = (key: string, at: number): TranscriptThinkingEntry => ({
  kind: "thinking",
  key,
  at,
  text: "hmm",
  truncated: false,
  empty: false,
});
const tool = (
  key: string,
  at: number,
  status: TranscriptToolEntry["status"] = "ok",
  id = `id-${key}`,
): TranscriptToolEntry => ({
  kind: "tool",
  key,
  at,
  id,
  name: "Read",
  input: "a.ts",
  status,
  inputRef: { ...ref, part: "input" },
  ...(status === "pending"
    ? {}
    : { result: { preview: "ok", truncated: false, bytes: 2, at: at + 1000, ref } }),
});

const kinds = (rows: TimelineRow[]) =>
  rows.map((r) => (r.kind === "turn" ? `turn[${r.items.map((i) => i.kind).join(",")}]` : r.kind));

describe("turn model", () => {
  it("labels each turn with the model and effort of its first entry that names them", () => {
    const rows = buildTimeline([
      user("u1", min(0)),
      { ...tool("a", min(0)), model: "claude-opus-5-5", effort: "medium" },
      reply("r1", min(1)),
      user("u2", min(2)),
      { ...reply("r2", min(2)), model: "claude-sonnet-5-5", effort: "high" },
    ]);
    const turns = rows.filter((r) => r.kind === "turn");
    expect(turns.map((t) => [t.model, t.effort])).toEqual([
      ["claude-opus-5-5", "medium"],
      ["claude-sonnet-5-5", "high"],
    ]);
  });
});

describe("notices", () => {
  const notice = (
    key: string,
    at: number,
    source: TranscriptNoticeEntry["source"],
    text = "note",
  ): TranscriptNoticeEntry => ({
    kind: "notice",
    key,
    at,
    source,
    text,
    truncated: false,
  });

  it("folds hook notes with the work around them and keeps other notices on their own", () => {
    const rows = buildTimeline([
      user("u1", min(0)),
      notice("n0", min(0), "command", "Set model to fable"),
      tool("a", min(1)),
      notice("h1", min(1), "hook", "PreToolUse hook: widened"),
      tool("b", min(1)),
      notice("i1", min(2), "interrupt", "Request interrupted by user"),
    ]);
    expect(kinds(rows)).toEqual(["you", "turn[notice,tool,notice,tool,notice]"]);
    const turn = rows[1] as Extract<TimelineRow, { kind: "turn" }>;
    const blocks = turnBlocks(turn.items);
    expect(blocks.map((b) => b.kind)).toEqual(["item", "work", "item"]);
    expect(workSummary(blocks[1] as Extract<(typeof blocks)[number], { kind: "work" }>)).toBe(
      "2 tools · 1 hook note",
    );
  });

  it("keeps Maomi tips and stops out of the fold", () => {
    const tip = notice("h2", min(1), "hook", "PostToolUse hook: maomi: new fn x ≈ 90% like y");
    const stop = { ...notice("h3", min(1), "hook", "Maomi stopped a search"), level: "warning" as const };
    const blocks = turnBlocks([
      { kind: "tool", key: "a", entry: tool("a", min(1)) },
      { kind: "notice", key: "h2", entry: tip },
      { kind: "tool", key: "b", entry: tool("b", min(1)) },
      { kind: "notice", key: "h3", entry: stop },
    ]);
    expect(blocks.map((b) => b.kind)).toEqual(["item", "item", "item", "item"]);
  });
});

describe("buildTimeline", () => {
  it("stamps each prompt's output tokens on its last turn row; the newest cycle is open", () => {
    const rows = buildTimeline([
      user("u1", min(0)),
      { ...think("th", min(0)), outputTokens: 120 },
      { ...reply("r1", min(1)), outputTokens: 30 },
      { ...tool("a", min(1)), outputTokens: 50 },
      reply("r2", min(2)),
      user("u2", min(3)),
      { ...reply("r3", min(3)), outputTokens: 7 },
    ]);
    const turns = rows.filter((r) => r.kind === "turn");
    expect(turns.map((t) => [t.tokens, t.open])).toEqual([
      [undefined, undefined],
      [200, undefined],
      [7, true],
    ]);
  });

  it("groups 2+ consecutive tool calls and leaves a lone call alone", () => {
    const rows = buildTimeline(
      [
        user("u", min(0)),
        tool("a", min(0)),
        think("th", min(0)),
        tool("b", min(1)),
        tool("c", min(1)),
        tool("d", min(1)),
        reply("r", min(2)),
      ],
      { gaps: false },
    );
    expect(kinds(rows)).toEqual(["you", "turn[tool,thinking,tools,reply]"]);
    const turn = rows[1] as Extract<TimelineRow, { kind: "turn" }>;
    const group = turn.items[2] as Extract<(typeof turn.items)[number], { kind: "tools" }>;
    expect(group.tools.map((t) => t.key)).toEqual(["b", "c", "d"]);
    // the group's key stays the first call's, so its open state survives a new call joining it
    expect(group.key).toBe("g:b");
  });

  it("measures thinking until the next entry and closes a turn after a reply", () => {
    const rows = buildTimeline([think("th", min(0)), reply("r1", min(0) + 12_000), tool("a", min(1))], {
      gaps: false,
    });
    expect(kinds(rows)).toEqual(["turn[thinking,reply]", "turn[tool]"]);
    const first = rows[0] as Extract<TimelineRow, { kind: "turn" }>;
    expect(first.items[0]).toMatchObject({ kind: "thinking", secs: 12 });
  });

  it("puts a day divider on top and a divider after pauses over 10 minutes", () => {
    const rows = buildTimeline(
      [user("u", min(0)), reply("r", min(1)), user("u2", min(13)), reply("r2", min(14))],
      {
        gaps: true,
        now: min(20),
      },
    );
    expect(kinds(rows)).toEqual(["gap", "you", "turn[reply]", "gap", "you", "turn[reply]"]);
    expect((rows[0] as { label: string }).label).toBe("Today · 13:48");
    expect((rows[3] as { label: string }).label).toBe("12 min later · 14:01");
  });

  it("matches drawer-sent messages to their prompt and keeps queued ones last", () => {
    const rows = buildTimeline([user("u", min(5), "Also  add a note"), reply("r", min(6))], {
      local: [
        { at: min(5) - 1000, text: "Also add a note", queued: false },
        { at: min(4), text: "not delivered yet", queued: false },
        { at: min(7), text: "bump the version", queued: true },
      ],
    });
    const you = rows.filter((r): r is Extract<TimelineRow, { kind: "you" }> => r.kind === "you");
    expect(you.map((r) => [r.text, r.via])).toEqual([
      ["not delivered yet", "maomi"],
      ["Also  add a note", "maomi"],
      ["bump the version", "queued"],
    ]);
    expect(you[1]!.entry?.key).toBe("u");
  });

  it("labels pauses in hours and across days", () => {
    expect(gapLabel(min(0), min(125), min(200))).toBe("2 h 5 min later · 15:53");
    expect(gapLabel(min(0), min(60 * 24), min(60 * 24))).toBe("Today · 13:48");
    expect(gapLabel(0, min(0), min(60 * 24))).toBe("Yesterday · 13:48");
  });
});

describe("paging merges", () => {
  it("prepends an older page, dropping duplicate keys", () => {
    const current = [tool("b", min(2)), reply("r", min(3))];
    const merged = prependOlder(current, [user("u", min(0)), tool("b", min(2))]);
    expect(merged.map((e) => e.key)).toEqual(["u", "b", "r"]);
  });

  it("re-pairs a call shown pending on one page with its result from another", () => {
    const older = [tool("x", min(1), "pending", "T1")];
    const newer: TranscriptEntry[] = [tool("x2", min(1), "ok", "T1"), reply("r", min(2))];
    const merged = normalizeEntries([...older, ...newer]);
    expect(merged).toHaveLength(2);
    expect(merged[0]).toMatchObject({ key: "x2", status: "ok" });
    // the resolved copy wins whatever the order
    expect(normalizeEntries([...newer, ...older])[0]).toMatchObject({ status: "ok" });
  });

  it("replaces the tail from the first shared entry and counts what is new", () => {
    const current = [user("u", min(0)), tool("a", min(1), "pending"), think("th", min(1))];
    const page = [tool("a", min(1), "ok"), think("th", min(1)), reply("r", min(2))];
    const out = mergeNewest(current, page);
    expect(out.entries.map((e) => e.key)).toEqual(["u", "a", "th", "r"]);
    expect(out.entries[1]).toMatchObject({ status: "ok" });
    expect(out.added).toBe(1);
    expect(out.reset).toBe(false);
  });

  it("resets when the fresh page shares nothing (or covers everything)", () => {
    expect(mergeNewest([user("u", min(0))], [reply("r", min(9))])).toMatchObject({ reset: true, added: 1 });
    expect(mergeNewest([user("u", min(0))], [user("u", min(0)), reply("r", min(1))]).reset).toBe(true);
    expect(mergeNewest([user("u", min(0))], [])).toMatchObject({ reset: false, added: 0 });
  });
});

describe("live calls and subagents", () => {
  it("treats only the trailing pending calls of a running session as live", () => {
    const entries = [
      tool("old", min(0), "pending", "P0"),
      reply("r", min(1)),
      tool("a", min(2), "ok"),
      tool("b", min(2), "pending", "P1"),
      think("th", min(3)),
    ];
    expect([...liveToolIds(entries, true)]).toEqual(["P1"]);
    expect(liveToolIds(entries, false).size).toBe(0);
    expect(newestAt(entries)).toBe(min(3));
  });

  it("returns the call's result unless it is only an async launch notice", () => {
    const call = (preview: string): TranscriptSubagentEntry => ({
      kind: "subagent",
      key: "s",
      at: min(0),
      id: "S1",
      status: "ok",
      inputRef: ref,
      prompt: "find it",
      promptTruncated: false,
      promptRef: ref,
      result: { preview, truncated: false, bytes: 1, at: min(1), ref },
    });
    const thread = [
      user("t", min(0), "find it"),
      reply("r1", min(1), "first"),
      reply("r2", min(2), "final answer"),
    ];
    expect(returnedText(call("Found 2 places"), thread)).toBe("Found 2 places");
    expect(isLaunchAck("Async agent launched successfully.\nagentId: abc")).toBe(true);
    expect(returnedText(call("Async agent launched successfully."), thread)).toBe("final answer");
    expect(returnedText(undefined, thread)).toBe("final answer");
  });

  it("formats sizes and picked answers", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(214 * 1024)).toBe("214 KB");
    expect(formatBytes(3.2 * 1024 * 1024)).toBe("3.2 MB");
    expect(isPicked("A, B", "B", true)).toBe(true);
    expect(isPicked("A, B", "B", false)).toBe(false);
    expect(isPicked(undefined, "B", false)).toBe(false);
  });
});

describe("ChatTimeline", () => {
  it("renders prompts, folds, groups, questions and subagent link rows", async () => {
    const entries: TranscriptEntry[] = [
      user("u", min(0), "Refactor the store"),
      { ...think("th", min(0)), empty: true },
      tool("a", min(1)),
      tool("b", min(1), "error"),
      reply("r", min(2), "**Done**"),
      {
        kind: "question",
        key: "q",
        at: min(3),
        id: "Q1",
        status: "ok",
        inputRef: ref,
        questions: [
          {
            question: "Keep it?",
            multiSelect: false,
            options: [{ label: "Keep" }, { label: "Migrate" }],
            answer: "Migrate",
            notes: "with a backup",
          },
        ],
      },
      {
        kind: "subagent",
        key: "s",
        at: min(4),
        id: "S1",
        status: "pending",
        inputRef: ref,
        prompt: "x",
        promptTruncated: false,
        promptRef: ref,
        description: "Explore",
      },
    ];
    const app = createSSRApp(ChatTimeline, {
      entries,
      sessionId: "s1",
      now: min(5),
      local: [{ at: min(5), text: "queued one", queued: true }],
    });
    app.provide(MAOMI_CLIENT, { call: vi.fn() } as unknown as UiClient);
    app.provide(MAOMI_STATE, {} as never);
    const html = await renderToString(app);
    expect(html).toContain("Refactor the store");
    // The thought and the two calls fold into one closed "Worked" block (its rows render once opened).
    expect(html).toMatch(
      /<b class="g-n"[^>]*>Worked<\/b><span class="g-names"[^>]*>1 thought · 2 tools<\/span>/,
    );
    expect(html).not.toContain("Thought (empty)");
    expect(html).toContain("1 failed");
    expect(html).toMatch(/<strong[^>]*>Done<\/strong>/);
    expect(html).toMatch(/class="opt sel"[^>]*>(?:(?!class="opt).)*Migrate/);
    expect(html).toContain("with a backup");
    expect(html).toContain("Subagent</b> · Explore");
    expect(html).toContain("queued · sends when the agent is ready");
  });
});

describe("useTranscriptPages", () => {
  function setup(pages: (TranscriptEntry[] | null)[], cursors: (number | null)[]) {
    let i = 0;
    const call = vi.fn(async () => {
      const at = Math.min(i++, pages.length - 1);
      const entries = pages[at];
      return entries === null || entries === undefined
        ? null
        : { entries, prevCursor: cursors[at] ?? null, fileBytes: 100 };
    });
    const app = createApp({});
    const client = { call } as unknown as UiClient;
    const scope = effectScope();
    const added: number[] = [];
    const state = app.runWithContext(() =>
      scope.run(() => useTranscriptPages(client, { sessionId: "s1", onAppend: (n) => added.push(n) }))!,
    );
    return { call, state, scope, added };
  }
  const settle = async () => {
    for (let k = 0; k < 6; k++) await nextTick();
  };

  it("keeps paging past empty pages and prepends older ones", async () => {
    const { call, state, scope } = setup([[], [reply("r", min(2))], [user("u", min(0))]], [50, 40, null]);
    await settle();
    expect(state.state.value).toBe("ready");
    expect(state.entries.value.map((e) => e.key)).toEqual(["r"]);
    expect(state.cursor.value).toBe(40);
    await state.loadOlder();
    expect(state.entries.value.map((e) => e.key)).toEqual(["u", "r"]);
    expect(state.cursor.value).toBeNull();
    expect(call).toHaveBeenCalledTimes(3);
    expect(call.mock.calls[1]).toEqual(["getTranscriptPage", "s1", { limit: 50, before: 50 }]);
    scope.stop();
  });

  it("reports a missing transcript", async () => {
    const { state, scope } = setup([null], []);
    await settle();
    expect(state.state.value).toBe("missing");
    scope.stop();
  });
});

describe("turnBlocks", () => {
  const turnOf = (rows: TimelineRow[], n = 0) =>
    rows.filter((r) => r.kind === "turn")[n] as Extract<TimelineRow, { kind: "turn" }>;

  it("folds a run of 2+ empty thoughts and calls; text thoughts, replies and lone items stand alone", () => {
    const empty = (key: string, at: number) => ({ ...think(key, at), text: "", empty: true });
    const rows = buildTimeline([
      user("u", min(0)),
      empty("t1", min(0)),
      tool("a", min(0)),
      tool("b", min(0), "error"),
      empty("t2", min(1)),
      think("t3", min(1)),
      reply("r", min(1)),
    ]);
    const blocks = turnBlocks(turnOf(rows).items);
    expect(blocks.map((b) => b.kind)).toEqual(["work", "item", "item"]);
    const work = blocks[0]!;
    if (work.kind !== "work") throw new Error("not work");
    expect(work.key).toBe("w:t1");
    expect(work.items.map((i) => i.kind)).toEqual(["thinking", "tools", "thinking"]);
    expect(workSummary(work)).toBe("2 thoughts · 2 tools");
    expect(work.tools.filter((t) => t.status === "error")).toHaveLength(1);
  });

  it("leaves a single thought or call unfolded", () => {
    const rows = buildTimeline([user("u", min(0)), tool("a", min(0)), reply("r", min(1))]);
    expect(turnBlocks(turnOf(rows).items).map((b) => b.kind)).toEqual(["item", "item"]);
  });
});

describe("lastExchanges", () => {
  const es = [
    user("u1", min(0)),
    reply("r1", min(1)),
    user("u2", min(2)),
    tool("a", min(2)),
    reply("r2", min(3)),
  ];
  it("cuts from the n-th newest prompt", () => {
    expect(lastExchanges(es, 1).map((e) => e.key)).toEqual(["u2", "a", "r2"]);
    expect(lastExchanges(es, 2).map((e) => e.key)).toEqual(["u1", "r1", "u2", "a", "r2"]);
    expect(lastExchanges(es, 3)).toHaveLength(5);
  });
});
