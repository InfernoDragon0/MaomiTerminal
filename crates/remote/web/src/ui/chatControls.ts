/**
 * View data of the chat panel's session controls (plan p-mwwxaoaechi5, card m-mwwxaoaf7jqd; mockup `chat-panel`
 * v16): the state-coloured session bar, its dropdown (new session, resume, running sessions) and the model + effort
 * picker's label and rows.
 */
import {
  formatTokens,
  modelDisplayName,
  modelFamily,
  type ChatEffort,
  type ChatMcpServer,
  type ChatMcpStatus,
  type ChatModelInfo,
  type ChatState,
} from "@maomi/core";
import { hm } from "./chatTimeline.js";
import type { UsageRow } from "./chatUsage.js";

/** Fixed semantic colours of the session bar: working blue, needs you amber, done green, stopped red. */
export type BarTone = "now" | "warn" | "ok" | "err";

export interface SessionBar {
  tone: BarTone;
  /** "Working", "Needs you", "Done 10:05", "Logged out". */
  label: string;
}

export function sessionBar(
  state: ChatState | "none",
  waiting: boolean,
  lastTurnAt: number | null,
): SessionBar {
  if (state === "logged-out") return { tone: "err", label: "Logged out" };
  if (state === "error") return { tone: "err", label: "Stopped" };
  if (waiting) return { tone: "warn", label: "Needs you" };
  if (state === "working" || state === "starting") return { tone: "now", label: "Working" };
  if (state === "closed") return { tone: "ok", label: "Ended" };
  if (lastTurnAt !== null) return { tone: "ok", label: `Done ${hm(lastTurnAt)}` };
  return { tone: "ok", label: "Ready" };
}

/** What one chat panel reports to the view (its row in Open chats, the session picker). */
export interface ChatStatus {
  sessionId: string | null;
  title: string;
  tone: "now" | "warn" | "idle";
  state: string;
  working: boolean;
  waiting: boolean;
  /** Nothing started yet: New chat can reuse this one. */
  empty: boolean;
}

const DAY_MS = 86_400_000;
const WEEKDAY = new Intl.DateTimeFormat("en", { weekday: "short" });

/** "now", "10:05", "yesterday", "Mon", then the date. */
export function whenText(at: number, now: number): string {
  if (now - at < 60_000) return "now";
  const day = (t: number) => new Date(t).setHours(0, 0, 0, 0);
  const days = Math.round((day(now) - day(at)) / DAY_MS);
  if (days <= 0) return hm(at);
  if (days === 1) return "yesterday";
  if (days < 7) return WEEKDAY.format(at);
  return new Date(at).toLocaleDateString("en", { month: "short", day: "numeric" });
}

/** The account's model row that `model` names (its alias or the id it resolves to). */
export function currentModel(
  models: readonly ChatModelInfo[] | null,
  model: string,
): ChatModelInfo | undefined {
  if (!models || !model) return undefined;
  return models.find((m) => m.value === model || m.resolvedModel === model);
}

/**
 * The name of the model the account's default resolves to ("Fable 5.2"): the `default` row's `resolvedModel` looked
 * up among the other rows, else formatted from the id. `undefined` when the list does not say.
 */
export function defaultModelName(models: readonly ChatModelInfo[] | null): string | undefined {
  const resolved = models?.find((m) => m.value === "default")?.resolvedModel;
  if (!resolved) return undefined;
  const named = models!.find((m) => m.value !== "default" && (m.value === resolved || m.resolvedModel === resolved));
  return named?.displayName ?? modelDisplayName(resolved);
}

/**
 * The picker button: "Opus 5.5 · high". The default model reads "Default model (Fable 5.2) · high": the name it
 * resolves to when known, and the picked effort, else the user's saved `defaultEffort`. The text before " · " is the
 * model name, so a name never holds that separator.
 */
export function pickerLabel(
  models: readonly ChatModelInfo[] | null,
  model: string,
  effort: ChatEffort | null,
  defaultEffort: ChatEffort | null = null,
): string {
  if (!model || model === "default") {
    const resolved = defaultModelName(models)?.replace(/ · /g, " ");
    const name = resolved ? `Default model (${resolved})` : "Default model";
    const shown = effort ?? defaultEffort;
    return shown ? `${name} · ${shown}` : name;
  }
  const row = currentModel(models, model);
  const name = (row?.displayName ?? modelDisplayName(model)).replace(/ · /g, " ");
  return effort ? `${name} · ${effort}` : name;
}

/** The model and effort a prompt cache was written with. */
export interface CacheKey {
  model: string;
  effort: ChatEffort | null;
}

export interface CacheChangeWarning {
  /** "500k context will be re-sent at full price: Fable 5.2 · high instead of Opus 5.5 · medium." */
  text: string;
  /** The change that restores the cached model and effort. */
  back: { model?: string; effort?: ChatEffort };
}

/** Compares models by the id they run as (`default` and `claude-opus-5-5` can be the same). */
function modelKey(models: readonly ChatModelInfo[] | null, model: string): string {
  return currentModel(models, model)?.resolvedModel ?? model;
}

/**
 * Warns before a message would re-send the whole context: the picked model or effort differs from the ones the
 * warm prompt cache was written with. `null` when nothing changed, nothing is cached or the cache is cold anyway.
 */
export function cacheChangeWarning(
  cached: CacheKey | null,
  current: CacheKey,
  models: readonly ChatModelInfo[] | null,
  contextTokens: number,
  cacheWarm: boolean,
): CacheChangeWarning | null {
  if (!cached || !cacheWarm || contextTokens <= 0 || !cached.model) return null;
  const modelChanged = !!current.model && modelKey(models, current.model) !== modelKey(models, cached.model);
  const effortChanged = (current.effort ?? null) !== (cached.effort ?? null);
  if (!modelChanged && !effortChanged) return null;
  const back: CacheChangeWarning["back"] = {};
  if (modelChanged) back.model = cached.model;
  if (effortChanged && cached.effort) back.effort = cached.effort;
  const now = pickerLabel(models, current.model, current.effort);
  const was = pickerLabel(models, cached.model, cached.effort);
  return {
    text: `${formatTokens(contextTokens)} context will be re-sent at full price: ${now} instead of ${was}.`,
    back,
  };
}

/** Colour family of a picker row (Fable plum, Opus sapphire, …). */
export function modelTone(m: Pick<ChatModelInfo, "value" | "resolvedModel" | "displayName">): string {
  return modelFamily(`${m.resolvedModel ?? ""} ${m.value} ${m.displayName}`);
}

/** The per-model weekly row (e.g. Fable) that belongs to a picker row, for its "88% this week" note. */
export function modelUse(
  rows: readonly UsageRow[],
  m: Pick<ChatModelInfo, "displayName">,
): UsageRow | undefined {
  const name = m.displayName.toLowerCase();
  return rows.find((r) => r.id.startsWith("model:") && name.includes(r.short.toLowerCase()));
}

// ---- /mcp (card m-mwxg5a4hv6jo) ---------------------------------------------------------------------------------

const MCP_STATUS_LABEL: Record<ChatMcpStatus, string> = {
  connected: "connected",
  failed: "failed",
  "needs-auth": "needs sign-in",
  pending: "connecting",
  disabled: "off",
};

/** The small line of an MCP server row: "connected · 14 tools · user". */
export function mcpServerLine(s: ChatMcpServer): string {
  return [MCP_STATUS_LABEL[s.status], s.tools !== undefined ? `${s.tools} tools` : "", s.scope ?? ""]
    .filter(Boolean)
    .join(" · ");
}
