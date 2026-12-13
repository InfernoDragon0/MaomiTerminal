/**
 * DOM-free logic of the Agent HQ chat timeline (D105, mockup `agent-hq-chat-timeline` v8): merging transcript
 * pages (older pages prepended, the newest page refreshed while a session runs), re-pairing tool calls with
 * their results across pages, and turning the entries into rows (gap dividers, "you" bubbles, turns with
 * consecutive tool calls folded into one group, compactions).
 *
 * Privacy (D105): entries live in component state only; nothing here stores or logs them.
 */
import type {
  TranscriptAssistantEntry,
  TranscriptCompactionEntry,
  TranscriptEntry,
  TranscriptQuestionEntry,
  TranscriptNoticeEntry,
  TranscriptSubagentEntry,
  TranscriptThinkingEntry,
  TranscriptToolEntry,
  TranscriptUserEntry,
} from "@maomi/core";
import { boardMockupId } from "./chatBoard.js";

/** Entries asked for per page (a page may hold a few more to finish a message). */
export const TRANSCRIPT_PAGE_SIZE = 50;
/** A pause longer than this gets a "12 min later" divider. */
export const GAP_MS = 10 * 60_000;

type ToolLike = Extract<TranscriptEntry, { id: string }>;

function isToolLike(e: TranscriptEntry): e is ToolLike {
  return e.kind === "tool" || e.kind === "question" || e.kind === "subagent";
}

/** The better copy of one entry seen twice: a call with its result beats a pending one, else the newer copy. */
function better(a: TranscriptEntry, b: TranscriptEntry): TranscriptEntry {
  if (isToolLike(a) && isToolLike(b)) {
    if (a.status !== "pending" && b.status === "pending") return a;
  }
  return b;
}

/**
 * Drops duplicates (same key, or the same `tool_use` id on two pages) keeping the first position and the better
 * copy, so a call shown `pending` on one page takes its result from the other.
 */
export function normalizeEntries(list: readonly TranscriptEntry[]): TranscriptEntry[] {
  const out: TranscriptEntry[] = [];
  const byKey = new Map<string, number>();
  const byTool = new Map<string, number>();
  for (const e of list) {
    const at = byKey.get(e.key) ?? (isToolLike(e) ? byTool.get(e.id) : undefined);
    if (at !== undefined) {
      out[at] = better(out[at]!, e);
      byKey.set(e.key, at);
      continue;
    }
    byKey.set(e.key, out.length);
    if (isToolLike(e)) byTool.set(e.id, out.length);
    out.push(e);
  }
  return out;
}

/** An older page joins in front of what is shown. */
export function prependOlder(
  current: readonly TranscriptEntry[],
  older: readonly TranscriptEntry[],
): TranscriptEntry[] {
  return normalizeEntries([...older, ...current]);
}

/**
 * A fresh newest page replaces the shown tail from the first entry they share. `reset`: nothing overlaps (or
 * the page covers everything shown), so the caller takes the page's `prevCursor` as the new "Load older" cursor.
 * `added`: entries that were not shown before (for "Jump to latest · N new").
 */
export function mergeNewest(
  current: readonly TranscriptEntry[],
  page: readonly TranscriptEntry[],
): { entries: TranscriptEntry[]; reset: boolean; added: number } {
  if (!page.length) return { entries: [...current], reset: false, added: 0 };
  const keys = new Set<string>();
  const tools = new Set<string>();
  for (const e of page) {
    keys.add(e.key);
    if (isToolLike(e)) tools.add(e.id);
  }
  const at = current.findIndex((e) => keys.has(e.key) || (isToolLike(e) && tools.has(e.id)));
  const entries = at < 0 ? normalizeEntries(page) : normalizeEntries([...current.slice(0, at), ...page]);
  const had = new Set(current.map((e) => e.key));
  const added = entries.filter((e) => !had.has(e.key)).length;
  return { entries, reset: at <= 0, added };
}

/**
 * `tool_use` ids of the calls still running: the pending calls at the end of the timeline (behind them only
 * thinking or other calls). Empty unless the session runs.
 */
export function liveToolIds(entries: readonly TranscriptEntry[], running: boolean): Set<string> {
  const out = new Set<string>();
  if (!running) return out;
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i]!;
    if (e.kind === "thinking") continue;
    if (!isToolLike(e)) break;
    if (e.status === "pending") out.add(e.id);
  }
  return out;
}

/** Newest time on the timeline (an entry, or a result that came later). */
export function newestAt(entries: readonly TranscriptEntry[]): number {
  let max = 0;
  for (const e of entries) {
    max = Math.max(max, e.at);
    if (isToolLike(e) && e.result) max = Math.max(max, e.result.at);
  }
  return max;
}

// ---- rows ---------------------------------------------------------------------------------------------------

/** A message sent from the drawer (memory only, D81). */
export interface LocalMessage {
  at: number;
  text: string;
  queued: boolean;
}

export type TurnItem =
  | { kind: "thinking"; key: string; entry: TranscriptThinkingEntry; secs: number }
  | { kind: "reply"; key: string; entry: TranscriptAssistantEntry }
  | { kind: "tool"; key: string; entry: TranscriptToolEntry }
  | { kind: "tools"; key: string; tools: TranscriptToolEntry[] }
  | { kind: "question"; key: string; entry: TranscriptQuestionEntry }
  | { kind: "subagent"; key: string; entry: TranscriptSubagentEntry }
  | { kind: "notice"; key: string; entry: TranscriptNoticeEntry };

export type TimelineRow =
  | { kind: "gap"; key: string; label: string }
  /** A "you" message: a transcript prompt, or a drawer-sent one not in the transcript yet (`entry` unset). */
  | {
      kind: "you";
      key: string;
      at: number;
      text: string;
      via: "terminal" | "maomi" | "queued";
      entry?: TranscriptUserEntry;
    }
  /**
   * Claude's side between two prompts: thinking, replies and calls; `at` is its first item's time. The last turn
   * row before the next prompt carries the cycle's output tokens (`tokens`, from the transcript's per-response
   * usage); `open` when no prompt follows it yet (the cycle may still grow).
   */
  | {
      kind: "turn";
      key: string;
      at: number;
      items: TurnItem[];
      tokens?: number;
      open?: boolean;
      /** The model and effort of the turn's first entry that names them. */
      model?: string;
      effort?: string;
    }
  | { kind: "compaction"; key: string; entry: TranscriptCompactionEntry };

export interface TimelineOptions {
  /** Messages sent from the drawer; delivered ones that show up in the transcript are matched to it. */
  local?: readonly LocalMessage[];
  /** Gap and day dividers (the main thread; subagent threads show times in their labels). */
  gaps?: boolean;
  now?: number;
}

function squash(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/** The transcript prompt a drawer-sent message became (sent at or after `at`, same text). */
function matchesLocal(e: TranscriptUserEntry, m: LocalMessage): boolean {
  if (e.at < m.at - 5_000) return false;
  const want = squash(m.text).slice(0, 200);
  return want.length > 0 && squash(e.text).includes(want);
}

/** Whole seconds a thinking block took (until the next entry), 0 when unknown. */
function thinkingSecs(entries: readonly TranscriptEntry[], i: number): number {
  const e = entries[i]!;
  const next = entries[i + 1];
  if (!next || !e.at || !next.at || next.at <= e.at) return 0;
  return Math.round((next.at - e.at) / 1000);
}

/** Builds the rows of a timeline (oldest first). */
export function buildTimeline(
  entries: readonly TranscriptEntry[],
  opts: TimelineOptions = {},
): TimelineRow[] {
  const now = opts.now ?? Date.now();
  const local = opts.local ?? [];
  // Drawer-sent messages: matched ones label their transcript prompt, the rest show on their own.
  const viaMaomi = new Set<string>();
  const loose: LocalMessage[] = [];
  for (const m of local) {
    if (m.queued) continue;
    const hit = entries.find(
      (e): e is TranscriptUserEntry => e.kind === "user" && !viaMaomi.has(e.key) && matchesLocal(e, m),
    );
    if (hit) viaMaomi.add(hit.key);
    else loose.push(m);
  }
  type Item = { e: TranscriptEntry; i: number } | { m: LocalMessage };
  const items: Item[] = entries.map((e, i) => ({ e, i }));
  for (const m of loose) {
    const at = items.findIndex((x) => ("e" in x ? x.e.at : x.m.at) > m.at);
    items.splice(at < 0 ? items.length : at, 0, { m });
  }

  const rows: TimelineRow[] = [];
  let turn: Extract<TimelineRow, { kind: "turn" }> | undefined;
  // Output tokens since the last prompt, stamped on the cycle's last turn row.
  let cycle: { turn?: Extract<TimelineRow, { kind: "turn" }>; tokens: number } = { tokens: 0 };
  const closeCycle = (open: boolean) => {
    if (cycle.turn && cycle.tokens > 0) {
      cycle.turn.tokens = cycle.tokens;
      if (open) cycle.turn.open = true;
    }
    cycle = { tokens: 0 };
  };
  let prevAt = 0;
  const gap = (at: number, key: string) => {
    if (!opts.gaps || !at) return;
    if (!prevAt || at - prevAt > GAP_MS) {
      rows.push({ kind: "gap", key: `gap:${key}`, label: gapLabel(prevAt, at, now) });
      turn = undefined;
    }
    prevAt = at;
  };
  for (const it of items) {
    if ("m" in it) {
      gap(it.m.at, `l${it.m.at}`);
      turn = undefined;
      closeCycle(false);
      rows.push({ kind: "you", key: `l:${it.m.at}`, at: it.m.at, text: it.m.text, via: "maomi" });
      continue;
    }
    const { e, i } = it;
    gap(e.at, e.key);
    if (e.kind === "user") {
      turn = undefined;
      closeCycle(false);
      rows.push({
        kind: "you",
        key: e.key,
        at: e.at,
        text: e.text,
        via: viaMaomi.has(e.key) ? "maomi" : "terminal",
        entry: e,
      });
      continue;
    }
    if (e.kind === "compaction") {
      turn = undefined;
      closeCycle(false);
      rows.push({ kind: "compaction", key: e.key, entry: e });
      continue;
    }
    if (!turn) {
      turn = { kind: "turn", key: `t:${e.key}`, at: e.at, items: [] };
      rows.push(turn);
    }
    cycle.turn = turn;
    cycle.tokens += e.outputTokens ?? 0;
    if (!turn.model && e.model) {
      turn.model = e.model;
      if (e.effort) turn.effort = e.effort;
    }
    const last = turn.items[turn.items.length - 1];
    switch (e.kind) {
      case "tool":
        // A call that saved or showed a mockup stays on its own line (its Open button stays in view).
        if (boardMockupId(e.name, e.input)) turn.items.push({ kind: "tool", key: e.key, entry: e });
        else if (last?.kind === "tools") last.tools.push(e);
        else if (last?.kind === "tool" && !boardMockupId(last.entry.name, last.entry.input))
          turn.items[turn.items.length - 1] = { kind: "tools", key: `g:${last.key}`, tools: [last.entry, e] };
        else turn.items.push({ kind: "tool", key: e.key, entry: e });
        break;
      case "thinking":
        turn.items.push({ kind: "thinking", key: e.key, entry: e, secs: thinkingSecs(entries, i) });
        break;
      case "assistant":
        turn.items.push({ kind: "reply", key: e.key, entry: e });
        turn = undefined; // a reply closes the turn
        break;
      case "question":
        turn.items.push({ kind: "question", key: e.key, entry: e });
        break;
      case "subagent":
        turn.items.push({ kind: "subagent", key: e.key, entry: e });
        break;
      case "notice":
        turn.items.push({ kind: "notice", key: e.key, entry: e });
        break;
    }
  }
  closeCycle(true);
  for (const m of local) {
    if (m.queued) rows.push({ kind: "you", key: `q:${m.at}`, at: m.at, text: m.text, via: "queued" });
  }
  return rows;
}

/** The entries from the `n`-th newest main-thread prompt on (an Agent HQ card's mini chat); all when fewer. */
export function lastExchanges(entries: readonly TranscriptEntry[], n: number): TranscriptEntry[] {
  let seen = 0;
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i]!;
    if (e.kind === "user" && !e.sidechain && ++seen === n) return entries.slice(i);
  }
  return [...entries];
}

// ---- work folds ---------------------------------------------------------------------------------------------

/**
 * A turn's items in display blocks: each run of 2+ thoughts / tool calls becomes one `work` block (folded under
 * "Worked · 3 thoughts · 6 tools", closed by default); replies, questions, subagent calls and a lone thought or call
 * stand on their own. The block key is its first item's, so it stays put while the run grows.
 */
export type TurnBlock =
  | { kind: "item"; key: string; items: [TurnItem] }
  | { kind: "work"; key: string; items: TurnItem[]; thoughts: number; tools: TranscriptToolEntry[] };

/**
 * Plain hook notes (context a hook added) belong to the calls around them, so they fold with the work. A hook that
 * stopped a call (warning) and Maomi's tips ("maomi: new fn … like …") stand alone, like every other notice.
 */
export function isQuietHookNote(e: TranscriptNoticeEntry): boolean {
  return e.source === "hook" && (e.level ?? "info") === "info" && !/^[^:]*hook: maomi:/i.test(e.text);
}
// Thoughts with text read in the chat (grey italics); empty ones (only a signature) fold with the work.
function isWork(it: TurnItem): boolean {
  return (
    (it.kind === "thinking" && it.entry.empty) ||
    (it.kind === "tool" && !boardMockupId(it.entry.name, it.entry.input)) ||
    it.kind === "tools" ||
    (it.kind === "notice" && isQuietHookNote(it.entry))
  );
}

export function turnBlocks(items: readonly TurnItem[]): TurnBlock[] {
  const out: TurnBlock[] = [];
  let run: TurnItem[] = [];
  const flush = () => {
    if (run.length >= 2) {
      const tools = run.flatMap((it) =>
        it.kind === "tool" ? [it.entry] : it.kind === "tools" ? it.tools : [],
      );
      const thoughts = run.filter((it) => it.kind === "thinking").length;
      out.push({ kind: "work", key: `w:${run[0]!.key}`, items: run, thoughts, tools });
    } else for (const it of run) out.push({ kind: "item", key: it.key, items: [it] });
    run = [];
  };
  for (const it of items) {
    if (isWork(it)) {
      run.push(it);
      continue;
    }
    flush();
    out.push({ kind: "item", key: it.key, items: [it] });
  }
  flush();
  return out;
}

/** "3 thoughts · 6 tools" for a work block's head. */
export function workSummary(b: Extract<TurnBlock, { kind: "work" }>): string {
  const parts: string[] = [];
  if (b.thoughts) parts.push(`${b.thoughts} ${b.thoughts === 1 ? "thought" : "thoughts"}`);
  if (b.tools.length) parts.push(`${b.tools.length} ${b.tools.length === 1 ? "tool" : "tools"}`);
  const hooks = b.items.filter((it) => it.kind === "notice").length;
  if (hooks) parts.push(`${hooks} hook ${hooks === 1 ? "note" : "notes"}`);
  return parts.join(" · ");
}

// ---- labels -------------------------------------------------------------------------------------------------

/** `13:48` */
export function hm(at: number): string {
  const d = new Date(at);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function dayStart(at: number): number {
  const d = new Date(at);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

/** "Today", "Yesterday" or "Mon 12 Oct". */
export function dayLabel(at: number, now: number): string {
  const days = Math.round((dayStart(now) - dayStart(at)) / 86_400_000);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  return new Date(at).toLocaleDateString(undefined, { weekday: "short", day: "numeric", month: "short" });
}

/** Divider text: the day at the top and across midnight, else how long the pause was. */
export function gapLabel(prev: number, at: number, now: number): string {
  if (!prev || dayStart(prev) !== dayStart(at)) return `${dayLabel(at, now)} · ${hm(at)}`;
  const min = Math.round((at - prev) / 60_000);
  const span = min < 60 ? `${min} min` : `${Math.floor(min / 60)} h${min % 60 ? ` ${min % 60} min` : ""}`;
  return `${span} later · ${hm(at)}`;
}

/** `512 B`, `214 KB`, `3.2 MB`. */
export function formatBytes(n: number): string {
  if (n < 1024) return `${Math.max(0, Math.round(n))} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

/** Seconds as `8s` / `1m 12s`. */
export function shortSecs(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  return s < 60 ? `${s}s` : `${Math.floor(s / 60)}m ${s % 60}s`;
}

/** Tool input JSON, indented when it parses. */
export function prettyJson(text: string): string {
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}

/** Long enough that the box clips it behind "Show more". */
export function needsClip(text: string): boolean {
  return text.length > 600 || text.split("\n").length > 6;
}

/** An async (background) subagent call returns only a launch notice, not the subagent's answer. */
export function isLaunchAck(text: string): boolean {
  return /^\s*(async )?agent (was )?launched|running in the background/i.test(text);
}

/** Names of a tool group's calls ("Read, Grep, Read"). */
export function toolNames(tools: readonly TranscriptToolEntry[]): string {
  return tools.map((t) => t.name).join(", ");
}

/** What a subagent handed back: its result unless that is just a launch notice, else its own last reply. */
export function returnedText(
  call: TranscriptSubagentEntry | undefined,
  thread: readonly TranscriptEntry[],
): string {
  const preview = call?.result?.preview ?? "";
  if (preview && !isLaunchAck(preview)) return preview;
  for (let i = thread.length - 1; i >= 0; i--) {
    const e = thread[i]!;
    if (e.kind === "assistant") return e.text;
  }
  return "";
}

/** CSS colour of a model's family (fixed `--mw-model-*` tokens; OpenAI models take the Codex hue). */
export function modelHue(model: string | undefined): string {
  const m = (model ?? "").toLowerCase();
  for (const f of ["fable", "opus", "sonnet", "haiku"]) if (m.includes(f)) return `var(--mw-model-${f})`;
  if (/gpt|codex|^o\d/.test(m)) return "var(--mw-agent-codex)";
  return "var(--mw-muted)";
}

/** Whether `label` is (one of) the answer(s) the user picked. */
export function isPicked(answer: string | undefined, label: string, multi: boolean): boolean {
  if (!answer) return false;
  return answer === label || (multi && answer.split(", ").includes(label));
}
