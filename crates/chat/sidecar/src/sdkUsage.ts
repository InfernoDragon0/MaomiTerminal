/**
 * Maps the SDK's usage answers to the chat panel's usage strip (plan p-mwwxaoaechi5, card m-mwwxaoaf6y6d): plan
 * windows from the experimental `/usage` call (5-hour, 7-day, per-model weekly rows such as Fable) and the context
 * fill from `getContextUsage()`. Unknown shapes map to nothing, since the usage call may change in any SDK release.
 */
import type { ChatContextUsage, ChatUsageWindow } from "./chatTypes.js";

type Rec = Record<string, unknown>;

function rec(v: unknown): Rec | undefined {
  return typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Rec) : undefined;
}

/** Fixed plan windows of the usage answer, in strip order: id, folded label, bar label. */
const FIXED_WINDOWS: readonly [key: string, short: string, label: string][] = [
  ["five_hour", "5h", "5-hour"],
  ["seven_day", "7d", "7-day"],
  ["seven_day_opus", "Opus", "Opus 7-day"],
  ["seven_day_sonnet", "Sonnet", "Sonnet 7-day"],
];

const MAX_MODEL_ROWS = 6;
const MAX_LABEL = 40;

function percentOf(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? Math.max(0, v) : null;
}

function isoMs(v: unknown): number | undefined {
  if (typeof v !== "string") return undefined;
  const ms = Date.parse(v);
  return Number.isFinite(ms) ? ms : undefined;
}

function windowOf(id: string, short: string, label: string, raw: Rec): ChatUsageWindow {
  // `utilization` is rounded to a whole percent, so one turn rarely moves it; the precise value does.
  const w: ChatUsageWindow = { id, short, label, percent: percentOf(raw.utilization_precise) ?? percentOf(raw.utilization) };
  const at = isoMs(raw.resets_at);
  if (at !== undefined) w.resetsAt = at;
  return w;
}

/**
 * Plan windows of a `usage_EXPERIMENTAL_…()` answer. `undefined` when plan limits do not apply (API key, Bedrock,
 * Vertex) or the shape is unknown; then the strip keeps the rate-limit events and the status line values.
 */
export function mapUsageWindows(raw: unknown): ChatUsageWindow[] | undefined {
  const m = rec(raw);
  const limits = rec(m?.rate_limits);
  if (!m || m.rate_limits_available !== true || !limits) return undefined;
  const out: ChatUsageWindow[] = [];
  for (const [key, short, label] of FIXED_WINDOWS) {
    const w = rec(limits[key]);
    if (w) out.push(windowOf(key, short, label, w));
  }
  const scoped = Array.isArray(limits.model_scoped) ? limits.model_scoped : [];
  for (const row of scoped.slice(0, MAX_MODEL_ROWS)) {
    const w = rec(row);
    const name = typeof w?.display_name === "string" ? w.display_name.trim().slice(0, MAX_LABEL) : "";
    if (w && name) out.push(windowOf(`model:${name}`, name, `${name} 7-day`, w));
  }
  return out;
}

/** The context fill of a `getContextUsage()` answer. */
export function mapContextUsage(raw: unknown): ChatContextUsage | undefined {
  const m = rec(raw);
  if (!m) return undefined;
  const tokens = m.totalTokens;
  const max = m.maxTokens;
  if (typeof tokens !== "number" || typeof max !== "number" || !(max > 0)) return undefined;
  // `percentage` is rounded to a whole percent: on a 1M window it stays put for many turns.
  return { tokens, maxTokens: max, percent: Math.max(0, (tokens / max) * 100) };
}

/**
 * A `rate_limit_event` window as a strip row. The event's `utilization` is a 0–1 share (the CLI passes the
 * unified rate-limit header on) and `resetsAt` is in seconds.
 */
export function rateLimitWindow(
  window: string,
  utilization?: number,
  resetsAt?: number,
): ChatUsageWindow | undefined {
  const fixed = FIXED_WINDOWS.find(([key]) => key === window);
  if (!fixed) return undefined;
  const w: ChatUsageWindow = {
    id: fixed[0],
    short: fixed[1],
    label: fixed[2],
    percent:
      typeof utilization === "number" && Number.isFinite(utilization) ? Math.max(0, utilization * 100) : null,
  };
  if (typeof resetsAt === "number" && resetsAt > 0) w.resetsAt = resetsAt < 1e12 ? resetsAt * 1000 : resetsAt;
  return w;
}
