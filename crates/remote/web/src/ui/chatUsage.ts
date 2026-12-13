/**
 * The chat panel's usage strip (plan p-mwwxaoaechi5, card m-mwwxaoaf6y6d; mockup `chat-panel` v16), as pure view
 * data: plan windows with reset times, the context fill, the session's tokens and cost, and the prompt cache timer.
 *
 * Window sources, best first: the SDK's usage call and rate-limit events (`ChatSessionState.windows`), then the
 * status line bridge (`snapshot.limits.claude`) for windows the chat has not reported yet.
 */
import {
  formatElapsed,
  formatTokens,
  type ChatContextUsage,
  type ChatModelUsage,
  type ChatUsageWindow,
  type ClaudeLimits,
} from "@maomi/core";

/** Usage colours (mockup v16): under 60 % ok, 60–85 % warn, over 85 % error. */
export type UsageLevel = "ok" | "warn" | "err";
/** The cache timer adds `hot` (orange) between warn and error. */
export type CacheLevel = UsageLevel | "hot";

export function usageLevel(percent: number | null): UsageLevel {
  if (percent === null) return "ok";
  return percent > 85 ? "err" : percent >= 60 ? "warn" : "ok";
}

export interface UsageRow {
  id: string;
  short: string;
  label: string;
  percent: number | null;
  level: UsageLevel;
  /** "resets 2h 10m", "resets Sat"; empty when unknown. */
  resets: string;
  /** Shown in the folded line. */
  folded: boolean;
}

const ORDER = ["five_hour", "seven_day"];
const WEEKDAY = new Intl.DateTimeFormat("en", { weekday: "short" });

/** Under a day: the time left; later: the weekday. */
export function resetsText(resetsAt: number | undefined, now: number): string {
  if (resetsAt === undefined) return "";
  const ms = resetsAt - now;
  if (ms <= 60_000) return "resets now";
  return ms < 86_400_000 ? `resets ${formatElapsed(ms)}` : `resets ${WEEKDAY.format(resetsAt)}`;
}

/** The status line's windows, as chat rows (fallback for ids the chat has not reported). */
function statusLineWindows(limits: ClaudeLimits | undefined): ChatUsageWindow[] {
  if (!limits) return [];
  const out: ChatUsageWindow[] = [];
  const add = (
    id: string,
    short: string,
    label: string,
    w: { usedPercent: number; resetsAt: number } | undefined,
  ) => {
    if (w) out.push({ id, short, label, percent: w.usedPercent, resetsAt: w.resetsAt });
  };
  add("five_hour", "5h", "5-hour", limits.fiveHour);
  add("seven_day", "7d", "7-day", limits.sevenDay);
  if (typeof limits.weeklyFable === "object") add("model:Fable", "Fable", "Fable 7-day", limits.weeklyFable);
  return out;
}

/**
 * Strip rows: 5-hour, 7-day, per-model rows (Fable), then the Opus / Sonnet windows. A window whose reset has
 * passed is dropped (its old value means nothing now). The folded line shows 5h, 7d and the per-model rows.
 */
export function usageRows(
  windows: Record<string, ChatUsageWindow>,
  limits: ClaudeLimits | undefined,
  now: number,
): UsageRow[] {
  const all = new Map<string, ChatUsageWindow>();
  for (const w of statusLineWindows(limits)) all.set(w.id, w);
  // A chat window without a value leaves the status line's value in place.
  for (const w of Object.values(windows)) if (w.percent !== null || !all.has(w.id)) all.set(w.id, w);
  const rank = (id: string) => {
    const i = ORDER.indexOf(id);
    return i >= 0 ? i : id.startsWith("model:") ? 2 : 3;
  };
  return [...all.values()]
    .filter((w) => w.resetsAt === undefined || w.resetsAt > now)
    .sort((a, b) => rank(a.id) - rank(b.id))
    .map((w) => ({
      id: w.id,
      short: w.short,
      label: w.label,
      percent: w.percent,
      level: usageLevel(w.percent),
      resets: resetsText(w.resetsAt, now),
      folded: rank(w.id) <= 2,
    }));
}

export interface ContextRow {
  percent: number;
  level: UsageLevel;
  /** "310k / 1M". */
  text: string;
}

export function contextRow(c: ChatContextUsage | null): ContextRow | null {
  if (!c) return null;
  return {
    percent: c.percent,
    level: usageLevel(c.percent),
    text: `${formatTokens(c.tokens)} / ${formatTokens(c.maxTokens)}`,
  };
}

export interface SessionTotals {
  tokens: number;
  /** Share of input read from the cache, 0–100; `null` before any input. */
  cachePercent: number | null;
  costUsd: number;
}

export function sessionTotals(models: readonly ChatModelUsage[], costUsd: number): SessionTotals | null {
  if (models.length === 0) return null;
  let tokens = 0;
  let input = 0;
  let read = 0;
  for (const m of models) {
    tokens += m.inputTokens + m.outputTokens + m.cacheReadTokens + m.cacheWriteTokens;
    input += m.inputTokens + m.cacheReadTokens + m.cacheWriteTokens;
    read += m.cacheReadTokens;
  }
  return { tokens, cachePercent: input > 0 ? Math.round((read / input) * 100) : null, costUsd };
}

export interface CacheTimer {
  /** Whole minutes left, rounded up (0 once expired). */
  minutes: number;
  expired: boolean;
  level: CacheLevel;
  /** "57m", "expired". */
  label: string;
  /** Share of the lifetime left, 0–1 (the draining bar). */
  fraction: number;
  /** Bar row text: "57m left", "cold · full price". */
  detail: string;
  title: string;
}

/** Colour steps toward expiry (mockup v16): green over 30m, amber ≤ 30m, orange ≤ 15m, red ≤ 5m and expired. */
export function cacheLevel(minutes: number): CacheLevel {
  return minutes <= 5 ? "err" : minutes <= 15 ? "hot" : minutes <= 30 ? "warn" : "ok";
}

/**
 * The prompt cache timer: counts down from the last turn's end over the last known cache lifetime. While Claude
 * works it shows the full lifetime, since each call refreshes the cache. `null` before a turn wrote a cache.
 */
export function cacheTimer(
  lastTurnAt: number | null,
  ttlMs: number | null,
  working: boolean,
  now: number,
): CacheTimer | null {
  if (ttlMs === null || ttlMs <= 0) return null;
  if (lastTurnAt === null && !working) return null;
  const leftMs = working || lastTurnAt === null ? ttlMs : Math.max(0, lastTurnAt + ttlMs - now);
  const minutes = Math.ceil(leftMs / 60_000);
  const expired = leftMs <= 0;
  const label = expired ? "expired" : `${minutes}m`;
  return {
    minutes,
    expired,
    level: cacheLevel(minutes),
    label,
    fraction: Math.min(1, leftMs / ttlMs),
    detail: expired ? "cold · full price" : `${label} left`,
    title: expired
      ? "Prompt cache expired: the next message re-reads the whole context at full price."
      : working
        ? `Prompt cache refreshes with each call while Claude works (${Math.round(ttlMs / 60_000)}-minute lifetime).`
        : `Prompt cache warm, about ${minutes} min left before it goes cold.`,
  };
}
