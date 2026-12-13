/**
 * Display formatting shared by every surface (VS Code status bar/QuickPick, desktop tray, dashboards) so the
 * same number always reads the same. Pure functions, locale-independent (en-US style), browser-safe.
 */
import type { DurationMs, EpochMs, ModelId, Percent, TokenCount, Usd } from "./types.js";

/** Text used for unknown values (unpriced cost, Weekly Fable without lookup). */
export const NA = "n/a";

function trimZeros(s: string): string {
  return s.includes(".") ? s.replace(/\.?0+$/, "") : s;
}

/**
 * Compact token count: `950`, `84k`, `610k`, `1.21M`, `9.8M`, `1.2B`.
 * < 1 000 → integer; < 1 000 000 → rounded thousands + "k"; else up to two decimals (trailing zeros trimmed).
 */
export function formatTokens(n: TokenCount): string {
  const v = Math.max(0, n);
  if (v < 1000) return String(Math.round(v));
  if (v < 999_500) return `${Math.round(v / 1000)}k`;
  if (v < 999_995_000) return `${trimZeros((v / 1_000_000).toFixed(2))}M`;
  return `${trimZeros((v / 1_000_000_000).toFixed(2))}B`;
}

/** Token count with thousands separators: `84,213`. */
export function formatTokensExact(n: TokenCount): string {
  return Math.round(n).toLocaleString("en-US");
}

/** Context as `84k/200k · 42%` (Agent HQ and session lists). */
export function formatContext(tokens: TokenCount, window: TokenCount, percent: Percent): string {
  return `${formatTokens(tokens)}/${formatTokens(window)} · ${formatPercent(percent, 0)}`;
}

/**
 * Percentage with a fixed number of decimals: `formatPercent(13.449, 2)` → `13.45%`,
 * `formatPercent(41.2)` → `41%`. Use 2 decimals for the 5h window and the Weekly % column.
 */
export function formatPercent(p: Percent | null | undefined, decimals = 0): string {
  if (p === null || p === undefined || !Number.isFinite(p)) return NA;
  return `${p.toFixed(decimals)}%`;
}

/** US dollars: `$19.73`, `$0.02`, `$1,234.50`; `null` → `n/a`. Amounts below half a cent show `$0.00`. */
export function formatUsd(v: Usd | null | undefined, partial = false): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return NA;
  const s = `$${v.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
  return partial ? `≥ ${s}` : s;
}

/**
 * Elapsed time for Agent HQ: `<1m`, `12m`, `1h 40m`, `2d 3h`.
 */
export function formatElapsed(ms: DurationMs): string {
  const totalMin = Math.floor(Math.max(0, ms) / 60_000);
  if (totalMin < 1) return "<1m";
  if (totalMin < 60) return `${totalMin}m`;
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  if (h < 24) return m ? `${h}h ${m}m` : `${h}h`;
  const d = Math.floor(h / 24);
  const rh = h % 24;
  return rh ? `${d}d ${rh}h` : `${d}d`;
}

/**
 * Live elapsed clock for Agent HQ cards: `m:ss` under an hour, `h:mm:ss` after (`30:50`, `1:21:07`).
 * Named apart from {@link formatClock}, which is a time of day.
 */
export function formatStopwatch(ms: DurationMs): string {
  const total = Math.floor(Math.max(0, ms) / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor(total / 60) % 60;
  const s = total % 60;
  const p = (n: number) => String(n).padStart(2, "0");
  return h ? `${h}:${p(m)}:${p(s)}` : `${m}:${p(s)}`;
}

/**
 * How long ago something happened, for Agent HQ history lists and idle rows: `now` (< 1 min), `12m ago`,
 * `1h 40m ago`, `2d 3h ago` (same units as {@link formatElapsed}).
 */
export function formatAgo(at: EpochMs, now: EpochMs = Date.now()): string {
  const ms = now - at;
  return ms < 60_000 ? "now" : `${formatElapsed(ms)} ago`;
}

/**
 * Coarse time until a reset for limit meters: `resets in 2h`, `resets in 3d`, `resets in 45m`,
 * `resets now`. Hours/days are floored (never promise a reset earlier than it happens).
 */
export function formatResetsIn(resetsAt: EpochMs, now: EpochMs = Date.now()): string {
  const ms = resetsAt - now;
  if (ms <= 60_000) return "resets now";
  const min = Math.floor(ms / 60_000);
  if (min < 60) return `resets in ${min}m`;
  const h = Math.floor(min / 60);
  if (h < 24) return `resets in ${h}h`;
  return `resets in ${Math.floor(h / 24)}d`;
}

/** Local `YYYY-MM-DD HH:mm` (session lists). */
export function formatDateTime(at: EpochMs): string {
  const d = new Date(at);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

/** Local `HH:mm:ss` ("last refreshed 11:32:05"). */
export function formatClock(at: EpochMs): string {
  const d = new Date(at);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}

/**
 * Short model name for badges: drops the `claude-` prefix and a `-YYYYMMDD` date, keeps a `[1m]` suffix
 * (`claude-haiku-4-5-20251001` → `haiku-4-5`, `claude-opus-5-5[1m]` → `opus-5-5[1m]`).
 */
export function shortModelName(model: ModelId): string {
  return model.replace(/^claude-/, "").replace(/-\d{8}(?=\[1m\]$|$)/, "");
}

/**
 * Display name of a model for labels: family and version (`claude-fable-5-1` → `Fable 5.1`,
 * `claude-opus-5-5[1m]` → `Opus 5.5 (1M)`, `claude-haiku-4-5-20251001` → `Haiku 4.5`, the older
 * `claude-3-5-sonnet-20241022` → `Sonnet 3.5`). Anything else is returned as {@link shortModelName} gives it.
 */
export function modelDisplayName(model: ModelId): string {
  const short = shortModelName(model);
  const long = short.endsWith("[1m]");
  const base = long ? short.slice(0, -4) : short;
  const m =
    /^(fable|opus|sonnet|haiku)(?:-(\d+)(?:-(\d+))?)?$/i.exec(base) ??
    /^(\d+)(?:-(\d+))?-(fable|opus|sonnet|haiku)$/i.exec(base);
  if (!m) return short;
  const [family, major, minor] = /^\d/.test(m[1]!) ? [m[3]!, m[1], m[2]] : [m[1]!, m[2], m[3]];
  const name = family.charAt(0).toUpperCase() + family.slice(1).toLowerCase();
  const version = major ? ` ${major}${minor ? `.${minor}` : ""}` : "";
  return `${name}${version}${long ? " (1M)" : ""}`;
}

/** Local calendar date `YYYY-MM-DD` of an instant. */
export function toLocalDate(at: EpochMs): string {
  const d = new Date(at);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** Upper bounds (exclusive) of context steps 1–3; from the last one on the step is 4. */
export const CONTEXT_STEP_THRESHOLDS = [40, 60, 80] as const;

/** Context colour step: 1 green, 2 yellow, 3 orange, 4 red. */
export type ContextStep = 1 | 2 | 3 | 4;

/**
 * Context colour step of a context fill percentage: < 40 → 1, < 60 → 2, < 80 → 3, else 4; `undefined` when
 * the percentage is unknown or not finite. Shared with the VS Code status bar (D72, D91) and the Agent HQ
 * context meter, so both show the same colour for the same fill.
 */
export function contextStep(percent: number | undefined | null): ContextStep | undefined {
  if (percent === undefined || percent === null || !Number.isFinite(percent)) return undefined;
  if (percent < CONTEXT_STEP_THRESHOLDS[0]) return 1;
  if (percent < CONTEXT_STEP_THRESHOLDS[1]) return 2;
  if (percent < CONTEXT_STEP_THRESHOLDS[2]) return 3;
  return 4;
}

/** Model family: `fable` | `opus` | `sonnet` | `haiku` | `other` (drives badge colours). */
export function modelFamily(model: ModelId | undefined): "fable" | "opus" | "sonnet" | "haiku" | "other" {
  const m = (model ?? "").toLowerCase();
  if (m.includes("fable")) return "fable";
  if (m.includes("opus")) return "opus";
  if (m.includes("sonnet")) return "sonnet";
  if (m.includes("haiku")) return "haiku";
  return "other";
}

/** Human family label for subagent rows: "Fable", "Opus", "Sonnet", "Haiku", else the model id (or "Agent"). */
export function modelFamilyLabel(model: ModelId | undefined): string {
  const f = modelFamily(model);
  if (f === "other") return model ?? "Agent";
  return f.charAt(0).toUpperCase() + f.slice(1);
}

/**
 * Ten-cell text bar used by the QuickPick and tray (`▰▰▱▱▱▱▱▱▱▱`). Cells are rounded (41 % → 4, 28 % → 3);
 * any value > 0 shows at least one cell.
 */
export function textMeter(percent: Percent, cells = 10): string {
  const p = Math.min(100, Math.max(0, percent));
  let filled = Math.round((p / 100) * cells);
  if (p > 0 && filled === 0) filled = 1;
  return "▰".repeat(filled) + "▱".repeat(cells - filled);
}
