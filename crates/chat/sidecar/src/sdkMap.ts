/**
 * Maps one Claude Agent SDK message (read as untrusted JSON, so the SDK's types never reach core) to the chat
 * events the UI shows. Pure: the session loop in `chatHost.ts` keeps the state.
 */
import {
  CHAT_LIMITS,
  type ChatBlock,
  type ChatEvent,
  type ChatModelUsage,
  type ChatResultImage,
  type ChatTask,
} from "./chatTypes.js";

/** Assistant `error` values that mean the user must log in again (decision X3: they do it in the CLI). */
const LOGGED_OUT_ERRORS: ReadonlySet<string> = new Set(["authentication_failed", "oauth_org_not_allowed"]);

/** What a mapped message means for the session, besides its events. */
export type SdkSignal = "logged-out" | "turn-end" | undefined;

export interface SdkMapped {
  events: ChatEvent[];
  signal: SdkSignal;
  /** The Claude session id the message carries, when any. */
  sessionId?: string;
}

type Rec = Record<string, unknown>;

function rec(v: unknown): Rec | undefined {
  return typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Rec) : undefined;
}
function s(v: unknown): string {
  return typeof v === "string" ? v : "";
}
function n(v: unknown): number {
  return typeof v === "number" && Number.isFinite(v) ? v : 0;
}
function clip(text: string, max: number): { text: string; truncated: boolean } {
  return text.length > max ? { text: text.slice(0, max), truncated: true } : { text, truncated: false };
}
function parentOf(m: Rec): { parentToolUseId?: string } {
  const p = s(m.parent_tool_use_id);
  return p ? { parentToolUseId: p } : {};
}

/**
 * What the mapper remembers between messages of one session: the id of the message being streamed, per thread
 * (`""` = the main thread, else the subagent's parent tool call), so text deltas carry the id of their message.
 */
export interface SdkMapContext {
  streaming: Map<string, string>;
}

export function newSdkMapContext(): SdkMapContext {
  return { streaming: new Map() };
}

/** Maps one SDK message. Unknown messages map to no events. */
export function mapSdkMessage(raw: unknown, ctx: SdkMapContext): SdkMapped {
  const m = rec(raw);
  if (!m) return { events: [], signal: undefined };
  const sessionId = s(m.session_id) || undefined;
  const out = (events: ChatEvent[], signal: SdkSignal = undefined): SdkMapped =>
    sessionId ? { events, signal, sessionId } : { events, signal };

  switch (m.type) {
    case "system":
      return out(mapSystem(m));
    case "stream_event":
      return out(mapStreamEvent(m, ctx));
    case "assistant": {
      const error = s(m.error);
      if (LOGGED_OUT_ERRORS.has(error)) return out([], "logged-out");
      return out(mapAssistant(m));
    }
    case "user":
      return out(mapToolResults(m));
    case "rate_limit_event":
      return out(mapRateLimit(m));
    case "result":
      return out([mapResult(m)], "turn-end");
    default:
      return out([]);
  }
}

function mapSystem(m: Rec): ChatEvent[] {
  if (m.subtype === "init") {
    return [
      {
        kind: "init",
        sessionId: s(m.session_id),
        model: s(m.model),
        cwd: s(m.cwd),
        permissionMode: s(m.permissionMode),
        claudeVersion: s(m.claude_code_version),
        authSource: s(m.apiKeySource),
      },
    ];
  }
  if (m.subtype === "api_retry") {
    return [
      { kind: "retry", attempt: n(m.attempt), maxRetries: n(m.max_retries), delayMs: n(m.retry_delay_ms) },
    ];
  }
  if (m.subtype === "background_tasks_changed") return [{ kind: "tasks", tasks: mapTasks(m.tasks) }];
  return [];
}

/** Live background tasks without subagents (the subagents strip has those) and ambient watchers. */
function mapTasks(raw: unknown): ChatTask[] {
  if (!Array.isArray(raw)) return [];
  const out: ChatTask[] = [];
  for (const v of raw) {
    const t = rec(v);
    const id = s(t?.task_id);
    const type = s(t?.task_type);
    if (!t || !id || id.length > CHAT_LIMITS.maxTaskId || t.ambient === true) continue;
    if (type === "local_agent" || s(t.subagent_type)) continue;
    out.push({ id, type, description: clip(s(t.description), CHAT_LIMITS.maxTaskText).text });
    if (out.length >= CHAT_LIMITS.maxTasks) break;
  }
  return out;
}

/** Partial text while Claude writes (`includePartialMessages`); the full `assistant` message follows. */
function mapStreamEvent(m: Rec, ctx: SdkMapContext): ChatEvent[] {
  const ev = rec(m.event);
  if (!ev) return [];
  const thread = s(m.parent_tool_use_id);
  // Only message_start carries the message id; the deltas after it belong to that message.
  if (ev.type === "message_start") {
    const id = s(rec(ev.message)?.id);
    if (id) ctx.streaming.set(thread, id);
    return [];
  }
  if (ev.type !== "content_block_delta") return [];
  const delta = rec(ev.delta);
  if (!delta || delta.type !== "text_delta") return [];
  const text = s(delta.text);
  if (!text) return [];
  const messageId = ctx.streaming.get(thread) ?? "";
  return [{ kind: "textDelta", messageId, index: n(ev.index), text, ...parentOf(m) }];
}

function mapAssistant(m: Rec): ChatEvent[] {
  const message = rec(m.message);
  if (!message) return [];
  const content = Array.isArray(message.content) ? message.content : [];
  const blocks: ChatBlock[] = [];
  for (const raw of content) {
    const b = rec(raw);
    if (!b) continue;
    if (b.type === "text" && s(b.text)) blocks.push({ type: "text", text: s(b.text) });
    else if (b.type === "thinking" && s(b.thinking)) blocks.push({ type: "thinking", text: s(b.thinking) });
    else if (b.type === "tool_use") {
      let json = "";
      try {
        json = JSON.stringify(b.input ?? {});
      } catch {
        json = "{}";
      }
      const c = clip(json, CHAT_LIMITS.maxToolInput);
      blocks.push({ type: "toolUse", id: s(b.id), name: s(b.name), input: c.text, truncated: c.truncated });
    }
  }
  if (blocks.length === 0) return [];
  return [{ kind: "assistant", messageId: s(message.id), model: s(message.model), blocks, ...parentOf(m) }];
}

/** Tool results come back as `user` messages with `tool_result` blocks; plain user echoes map to nothing. */
function mapToolResults(m: Rec): ChatEvent[] {
  const message = rec(m.message);
  const content = message && Array.isArray(message.content) ? message.content : [];
  const events: ChatEvent[] = [];
  for (const raw of content) {
    const b = rec(raw);
    if (!b || b.type !== "tool_result") continue;
    const parts = typeof b.content === "string" ? [{ type: "text", text: b.content }] : b.content;
    let text = "";
    const images: ChatResultImage[] = [];
    for (const p of Array.isArray(parts) ? parts : []) {
      const part = rec(p);
      if (!part) continue;
      if (part.type === "text") text += (text ? "\n" : "") + s(part.text);
      else if (part.type === "image") {
        const img = resultImage(rec(part.source));
        if (img) images.push(img);
      }
    }
    const c = clip(text, CHAT_LIMITS.maxToolResultText);
    events.push({
      kind: "toolResult",
      toolUseId: s(b.tool_use_id),
      isError: b.is_error === true,
      text: c.text,
      truncated: c.truncated,
      images,
      ...parentOf(m),
    });
  }
  return events;
}

const IMAGE_TYPES: ReadonlySet<string> = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);

function resultImage(source: Rec | undefined): ChatResultImage | undefined {
  if (!source || source.type !== "base64") return undefined;
  const mediaType = s(source.media_type);
  const data = s(source.data);
  if (!IMAGE_TYPES.has(mediaType) || !data) return undefined;
  if (data.length > CHAT_LIMITS.maxImageBase64)
    return { mediaType, omittedBytes: Math.floor((data.length * 3) / 4) };
  return { mediaType: mediaType as "image/png", data };
}

function mapRateLimit(m: Rec): ChatEvent[] {
  const info = rec(m.rate_limit_info);
  if (!info) return [];
  const ev: ChatEvent = {
    kind: "rateLimit",
    window: s(info.rateLimitType) || "unknown",
    status: s(info.status),
  };
  if (typeof info.utilization === "number") ev.utilization = info.utilization;
  if (typeof info.resetsAt === "number") ev.resetsAt = info.resetsAt;
  return [ev];
}

const HOUR_MS = 3_600_000;
const FIVE_MIN_MS = 300_000;

function mapResult(m: Rec): ChatEvent {
  const models: ChatModelUsage[] = [];
  const usage = rec(m.modelUsage);
  let wrote1h = false;
  let wrote5m = false;
  for (const [model, raw] of Object.entries(usage ?? {})) {
    const u = rec(raw);
    if (!u) continue;
    if (n(u.cacheCreationEphemeral1hInputTokens) > 0) wrote1h = true;
    if (n(u.cacheCreationEphemeral5mInputTokens) > 0) wrote5m = true;
    models.push({
      model,
      inputTokens: n(u.inputTokens),
      outputTokens: n(u.outputTokens),
      cacheReadTokens: n(u.cacheReadInputTokens),
      cacheWriteTokens: n(u.cacheCreationInputTokens),
      costUsd: n(u.costUSD),
    });
  }
  const errors = (Array.isArray(m.errors) ? m.errors : [])
    .filter((e): e is string => typeof e === "string")
    .map((e) => clip(e, CHAT_LIMITS.maxErrorText).text);
  const ev: ChatEvent = {
    kind: "turnEnd",
    ok: m.subtype === "success" && m.is_error !== true,
    subtype: s(m.subtype),
    durationMs: n(m.duration_ms),
    costUsd: n(m.total_cost_usd),
    models,
    errors,
  };
  // The main conversation decides the timer: a 1 h write outlives any 5 min write of the same turn.
  if (wrote1h) ev.cacheTtlMs = HOUR_MS;
  else if (wrote5m) ev.cacheTtlMs = FIVE_MIN_MS;
  return ev;
}
