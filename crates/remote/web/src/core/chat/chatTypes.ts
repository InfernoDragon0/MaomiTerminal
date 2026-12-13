/**
 * Shapes of the Maomi chat panel (plan p-mwwxaoaechi5, card m-mwwxaoae119u): Claude sessions the host runs through
 * the Claude Agent SDK. Host actions `chatStart` / `chatSend` / `chatInterrupt` / `chatClose`, the `chatEvent` push,
 * and the validators of their (untrusted) arguments. Browser-safe: the Node side is `chatHost.ts`.
 *
 * Auth (decision X3): the host never logs in or reads credentials. It runs the user's installed `claude`, which uses
 * the user's own login; a logged-out session ends in state `logged-out` and the UI tells the user to run `/login`.
 */

export const CHAT_LIMITS = {
  /** Characters of one user message. */
  maxInputText: 100_000,
  /** Images attached to one user message. */
  maxInputImages: 8,
  /** Base64 characters of one attached or forwarded image (~3 MB of bytes). */
  maxImageBase64: 4_000_000,
  /** Characters of a tool result's text forwarded to the UI; the rest is cut. */
  maxToolResultText: 20_000,
  /** Characters of a tool call's input (JSON) forwarded to the UI; the rest is cut. */
  maxToolInput: 8_000,
  /** Characters of an error message forwarded to the UI. */
  maxErrorText: 2_000,
  /** Characters of a permission prompt's reason: a Maomi delete preview lists up to 15 paths and its notes. */
  maxPromptReason: 8_000,
  /** Chat sessions one host runs at once. */
  maxSessions: 8,
  modelMax: 64,
  pathMax: 4096,
  /** Characters of an editor selection sent as context. */
  maxSelectionText: 20_000,
  /** Characters of an @-file search. */
  maxFileQuery: 200,
  /** Files one @-file search lists. */
  maxFileResults: 30,
  /** Background tasks one `tasks` event lists. */
  maxTasks: 50,
  /** Characters of a background task's description. */
  maxTaskText: 300,
  /** Characters of a task or tool_use id the UI sends back. */
  maxTaskId: 128,
  /** Characters of an MCP server name. */
  maxMcpName: 128,
  /** MCP servers one status read lists. */
  maxMcpServers: 64,
} as const;

export const CHAT_MCP_STATUSES = ["connected", "failed", "needs-auth", "pending", "disabled"] as const;
export type ChatMcpStatus = (typeof CHAT_MCP_STATUSES)[number];

/** One MCP server of a chat (the SDK's `mcpServerStatus()`), for the panel's /mcp popover. */
export interface ChatMcpServer {
  name: string;
  status: ChatMcpStatus;
  /** Tools it offers (known once connected). */
  tools?: number;
  /** Why it failed (status `failed`). */
  error?: string;
  /** Config scope or origin: project, user, local, plugin, claudeai, … */
  scope?: string;
}

/**
 * A live background task of the chat (SDK `background_tasks_changed`): a backgrounded shell, a Monitor or another
 * non-agent task. Subagents (`local_agent`) and ambient tasks are left out; the subagents strip shows the former.
 */
export interface ChatTask {
  id: string;
  /** The SDK's `task_type`, such as `local_bash` or `monitor`. */
  type: string;
  description: string;
}

export const CHAT_EFFORTS = ["low", "medium", "high", "xhigh", "max"] as const;
export type ChatEffort = (typeof CHAT_EFFORTS)[number];

/** Permission modes the panel offers (Ask / Auto edit / Plan / Auto in the composer). */
export const CHAT_MODES = ["default", "acceptEdits", "plan", "auto"] as const;
export type ChatMode = (typeof CHAT_MODES)[number];

export const CHAT_IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"] as const;
export type ChatImageType = (typeof CHAT_IMAGE_TYPES)[number];

/** Answer of `chatStart`. */
export interface ChatStarted {
  chatId: string;
}

/** Argument of `chatStart`. */
export interface ChatStartRequest {
  /** Absolute folder the session runs in; the host only accepts folders it has open. */
  cwd: string;
  /** Model alias or id (`opus`, `claude-opus-5-5`); absent = the CLI default. */
  model?: string;
  effort?: ChatEffort;
  mode?: ChatMode;
  /** Claude session id to continue (a past session of this folder). */
  resume?: string;
}

/** Argument of `chatConfigure`: what to change in a running chat (at least one field). */
export interface ChatConfig {
  /** Model alias or id; `"default"` = the account's default model. */
  model?: string;
  effort?: ChatEffort;
  mode?: ChatMode;
}

/** One model the account offers (`chatModels`, the SDK's `supportedModels()`). */
export interface ChatModelInfo {
  /** Alias or id to pass as `model` (`default`, `opus`, `claude-fable-5-2`). */
  value: string;
  /** Wire id the alias resolves to, when known. */
  resolvedModel?: string;
  displayName: string;
  description: string;
  /** Effort levels the model takes; empty = no effort control. */
  efforts: ChatEffort[];
  /** `false` when the model does not support auto mode; absent when the SDK does not say. */
  autoMode?: boolean;
}

/**
 * The last model list the host got from Claude (`chatModelsCached`), kept in `<maomiDataDir>/chat/models.json` so the
 * picker opens at once. Models only: no account, organisation or token.
 */
export interface ChatModelsCache {
  models: ChatModelInfo[];
  /** Epoch ms of the answer. */
  at: number;
  /** The user's saved `effortLevel`; absent when none is saved (the model's built-in default is not exposed). */
  defaultEffort?: ChatEffort;
}

/** One slash command the chat offers (`chatCommands`, the SDK's `supportedCommands()`). */
export interface ChatCommand {
  /** Without the leading slash. */
  name: string;
  description: string;
  /** "<file>", or empty. */
  argumentHint: string;
}

/** The editor's active file and selection (`chatEditorContext`), sent with a message as context. */
export interface ChatEditorContext {
  /** Relative to the chat folder, `/`-separated. */
  path: string;
  /** 1-based, inclusive; equal when nothing is selected (the cursor line). */
  startLine: number;
  endLine: number;
  /** The selected text, cut at {@link CHAT_LIMITS.maxSelectionText}; empty when nothing is selected. */
  text: string;
  truncated: boolean;
}

export interface ChatImage {
  mediaType: ChatImageType;
  /** Base64, no `data:` prefix. */
  data: string;
}

/** Argument of `chatSend`. */
export interface ChatInput {
  text: string;
  images?: ChatImage[];
}

export type ChatState = "starting" | "idle" | "working" | "logged-out" | "error" | "closed";

/** One block of an assistant message. Tool input is JSON text, cut at {@link CHAT_LIMITS.maxToolInput}. */
export type ChatBlock =
  | { type: "text"; text: string }
  | { type: "thinking"; text: string }
  | { type: "toolUse"; id: string; name: string; input: string; truncated: boolean };

/** An image of a tool result: forwarded when small enough, else only its type and size. */
export type ChatResultImage = ChatImage | { mediaType: string; omittedBytes: number };

/** One AskUserQuestion question shown in the chat. */
export interface ChatQuestion {
  question: string;
  header: string;
  multiSelect: boolean;
  options: { label: string; description: string }[];
}

/**
 * The chat's own permission prompt (`canUseTool`): the SDK asks only when no hook decided (the Maomi mod or hooks
 * ask Agent HQ first; lesson L75), so this is the chat's stand-in for Claude Code's dialog.
 * - `tool`: allow once, allow for this session (when the SDK suggested rules), deny;
 * - `plan` (`ExitPlanMode`): approve with auto edits, approve and ask before edits, keep planning;
 * - `question` (`AskUserQuestion`): pick options or write an answer.
 */
export interface ChatPrompt {
  id: string;
  kind: "tool" | "plan" | "question";
  toolName: string;
  /** The tool input as JSON, cut at {@link CHAT_LIMITS.maxToolInput}. */
  input: string;
  /** The SDK's one-line title / reason, when it gave one. */
  title?: string;
  reason?: string;
  blockedPath?: string;
  /** "Allow for this session" is offered (the SDK suggested rules for it). */
  canAllowSession: boolean;
  /** `plan`: the plan text. */
  plan?: string;
  /** `question`: the questions. */
  questions?: ChatQuestion[];
  /** Set when a subagent asks. */
  parentToolUseId?: string;
}

export const CHAT_PROMPT_DECISIONS = [
  "allow-once",
  "allow-session",
  "deny",
  "plan-auto-edits",
  "plan-manual",
  "answer",
] as const;
export type ChatPromptDecision = (typeof CHAT_PROMPT_DECISIONS)[number];

/** Argument of `chatAnswerPrompt`. `answers` (question text → answer) goes with `answer`. */
export interface ChatPromptAnswer {
  decision: ChatPromptDecision;
  /** Why it was denied (told to Claude). */
  message?: string;
  answers?: Record<string, string>;
}

export interface ChatModelUsage {
  model: string;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  costUsd: number;
}

/** One plan window of the usage strip (5-hour, 7-day, or a per-model weekly row such as Fable). */
export interface ChatUsageWindow {
  /** `five_hour`, `seven_day`, `seven_day_opus`, `seven_day_sonnet`, or `model:<name>` for a per-model row. */
  id: string;
  /** Folded-line label: "5h", "7d", "Fable". */
  short: string;
  /** Bar label: "5-hour", "Fable 7-day". */
  label: string;
  /** Used share, 0–100 (may exceed 100); `null` when the server gave no value. */
  percent: number | null;
  /** Epoch ms. */
  resetsAt?: number;
}

export interface ChatContextUsage {
  tokens: number;
  maxTokens: number;
  /** 0–100 (may exceed 100). */
  percent: number;
}

/**
 * What a chat session reports. `parentToolUseId` is set on events of a subagent (the Agent tool call that runs it).
 */
export type ChatEvent =
  | { kind: "state"; state: ChatState; message?: string }
  | {
      kind: "init";
      sessionId: string;
      model: string;
      cwd: string;
      permissionMode: string;
      claudeVersion: string;
      /** `none` = the user's Claude login (subscription); otherwise where the API key came from. */
      authSource: string;
    }
  | { kind: "textDelta"; messageId: string; index: number; text: string; parentToolUseId?: string }
  | { kind: "assistant"; messageId: string; model: string; blocks: ChatBlock[]; parentToolUseId?: string }
  | {
      kind: "toolResult";
      toolUseId: string;
      isError: boolean;
      text: string;
      truncated: boolean;
      images: ChatResultImage[];
      parentToolUseId?: string;
    }
  | { kind: "prompt"; prompt: ChatPrompt }
  /** A prompt ended: answered (here or by a stop / close) — the UI removes it. */
  | { kind: "promptDone"; id: string; outcome: "allowed" | "denied" | "cancelled" }
  | { kind: "rateLimit"; window: string; status: string; utilization?: number; resetsAt?: number }
  /**
   * Usage read after a turn: plan windows from the SDK's experimental usage call (absent when it failed or plan
   * limits do not apply) and the context fill.
   */
  | { kind: "usage"; windows?: ChatUsageWindow[]; context?: ChatContextUsage }
  | { kind: "retry"; attempt: number; maxRetries: number; delayMs: number }
  /** The full set of live background tasks after a change: replace the old set. */
  | { kind: "tasks"; tasks: ChatTask[] }
  /** A `chatConfigure` change took effect (only the changed fields). */
  | { kind: "config"; model?: string; effort?: ChatEffort; mode?: ChatMode }
  | {
      kind: "turnEnd";
      ok: boolean;
      subtype: string;
      durationMs: number;
      /** Running total of this session's estimated cost (an estimate, not a bill). */
      costUsd: number;
      models: ChatModelUsage[];
      errors: string[];
      /**
       * Lifetime of the prompt cache this turn wrote (1 h or 5 min), for the panel's cache timer: it counts down from
       * this event. Absent when the turn wrote no cache (it read a warm one: the earlier lifetime still applies).
       */
      cacheTtlMs?: number;
    };

/** Host → UI push: one event of one chat. `seq` counts up per chat so a UI can spot a gap. */
export interface ChatEventMessage {
  type: "chatEvent";
  chatId: string;
  seq: number;
  event: ChatEvent;
}

// ---------------------------------------------------------------------------------------------------------
// Validators (UI input is untrusted)
// ---------------------------------------------------------------------------------------------------------

export type ChatParsed<T> = { ok: true; value: T } | { ok: false; error: string };

/** A chat id the host made (`newChatId`). */
export const CHAT_ID_PATTERN = /^c-[a-z0-9]{6,32}$/;
/** A Claude session id (uuid-like). */
const SESSION_PATTERN = /^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/;
/** A model alias or id, e.g. `opus`, `claude-opus-5-5`, `claude-opus-5-5[1m]`. */
const MODEL_PATTERN = /^[a-z0-9][a-z0-9._\-[\]]*$/;
const BASE64_PATTERN = /^[A-Za-z0-9+/]+={0,2}$/;

function isRecord(v: unknown): v is Record<string, unknown> {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return false;
  const proto = Object.getPrototypeOf(v) as unknown;
  return proto === Object.prototype || proto === null;
}

function unknownKey(
  v: Record<string, unknown>,
  allowed: readonly string[],
  what: string,
): string | undefined {
  const extra = Object.keys(v).find((k) => !allowed.includes(k));
  return extra === undefined ? undefined : `${what} has an unknown field "${extra.slice(0, 40)}"`;
}

function hasControl(s: string): boolean {
  // eslint-disable-next-line no-control-regex
  return /[\u0000-\u001f]/.test(s);
}

/** A prompt id the host made. */
export const CHAT_PROMPT_ID_PATTERN = /^p-[a-z0-9]{6,32}$/;
const MAX_ANSWER_TEXT = 2000;
const MAX_ANSWERS = 8;

export function parseChatPromptId(v: unknown): ChatParsed<string> {
  return typeof v === "string" && CHAT_PROMPT_ID_PATTERN.test(v)
    ? { ok: true, value: v }
    : { ok: false, error: "promptId must be a prompt id" };
}

export function parseChatPromptAnswer(v: unknown): ChatParsed<ChatPromptAnswer> {
  if (!isRecord(v)) return { ok: false, error: "answer must be an object" };
  const extra = unknownKey(v, ["decision", "message", "answers"], "answer");
  if (extra) return { ok: false, error: extra };
  if (!(CHAT_PROMPT_DECISIONS as readonly unknown[]).includes(v.decision))
    return { ok: false, error: `decision must be one of ${CHAT_PROMPT_DECISIONS.join(", ")}` };
  const out: ChatPromptAnswer = { decision: v.decision as ChatPromptDecision };
  if (v.message !== undefined) {
    if (typeof v.message !== "string" || v.message.length > MAX_ANSWER_TEXT)
      return { ok: false, error: `message must be text of at most ${MAX_ANSWER_TEXT} characters` };
    out.message = v.message;
  }
  if (v.answers !== undefined) {
    if (!isRecord(v.answers)) return { ok: false, error: "answers must be an object" };
    const entries = Object.entries(v.answers);
    if (entries.length > MAX_ANSWERS) return { ok: false, error: `at most ${MAX_ANSWERS} answers` };
    const answers: Record<string, string> = Object.create(null) as Record<string, string>;
    for (const [q, a] of entries) {
      if (q.length > MAX_ANSWER_TEXT || typeof a !== "string" || a.length > MAX_ANSWER_TEXT)
        return { ok: false, error: "each answer must be text" };
      answers[q] = a;
    }
    out.answers = answers;
  }
  if (out.decision === "answer" && !out.answers) return { ok: false, error: "an answer needs answers" };
  return { ok: true, value: out };
}

/** A background task id or a tool_use id (`toolu_…`): word characters and dashes only. */
const CHAT_TASK_ID_PATTERN = /^[A-Za-z0-9_-]+$/;

export function parseChatTaskId(v: unknown, what = "taskId"): ChatParsed<string> {
  return typeof v === "string" && v.length <= CHAT_LIMITS.maxTaskId && CHAT_TASK_ID_PATTERN.test(v)
    ? { ok: true, value: v }
    : { ok: false, error: `${what} must be a task id` };
}

/** An MCP server name as the status lists it ("maomi-board", "claude.ai Figma", "plugin:x:y"): no control chars. */
export function parseChatMcpName(v: unknown): ChatParsed<string> {
  return typeof v === "string" && v.trim() !== "" && v.length <= CHAT_LIMITS.maxMcpName && !hasControl(v)
    ? { ok: true, value: v }
    : { ok: false, error: "server must be an MCP server name" };
}

export function parseChatId(v: unknown): ChatParsed<string> {
  return typeof v === "string" && CHAT_ID_PATTERN.test(v)
    ? { ok: true, value: v }
    : { ok: false, error: "chatId must be a chat id" };
}

/** A chat's folder: an absolute-looking path without control characters (the host checks it is open). */
export function parseChatCwd(v: unknown): ChatParsed<string> {
  if (typeof v !== "string" || v === "" || v.length > CHAT_LIMITS.pathMax || hasControl(v))
    return { ok: false, error: "cwd must be a folder path" };
  return { ok: true, value: v };
}

/** The model / effort / mode fields shared by `chatStart` and `chatConfigure`. */
function parseConfigFields(v: Record<string, unknown>, out: ChatConfig): string | undefined {
  if (v.model !== undefined) {
    if (typeof v.model !== "string" || v.model.length > CHAT_LIMITS.modelMax || !MODEL_PATTERN.test(v.model))
      return "model must be a model alias or id";
    out.model = v.model;
  }
  if (v.effort !== undefined) {
    if (!(CHAT_EFFORTS as readonly unknown[]).includes(v.effort))
      return `effort must be one of ${CHAT_EFFORTS.join(", ")}`;
    out.effort = v.effort as ChatEffort;
  }
  if (v.mode !== undefined) {
    if (!(CHAT_MODES as readonly unknown[]).includes(v.mode))
      return `mode must be one of ${CHAT_MODES.join(", ")}`;
    out.mode = v.mode as ChatMode;
  }
  return undefined;
}

/** An @-file search: text without control characters (may be empty: the first files). */
export function parseChatFileQuery(v: unknown): ChatParsed<string> {
  if (typeof v !== "string" || v.length > CHAT_LIMITS.maxFileQuery || hasControl(v))
    return { ok: false, error: `query must be text of at most ${CHAT_LIMITS.maxFileQuery} characters` };
  return { ok: true, value: v };
}

export function parseChatConfig(v: unknown): ChatParsed<ChatConfig> {
  if (!isRecord(v)) return { ok: false, error: "config must be an object" };
  const extra = unknownKey(v, ["model", "effort", "mode"], "config");
  if (extra) return { ok: false, error: extra };
  const out: ChatConfig = {};
  const error = parseConfigFields(v, out);
  if (error) return { ok: false, error };
  if (Object.keys(out).length === 0) return { ok: false, error: "config must change model, effort or mode" };
  return { ok: true, value: out };
}

export function parseChatStartRequest(v: unknown): ChatParsed<ChatStartRequest> {
  if (!isRecord(v)) return { ok: false, error: "request must be an object" };
  const extra = unknownKey(v, ["cwd", "model", "effort", "mode", "resume"], "request");
  if (extra) return { ok: false, error: extra };
  const cwd = parseChatCwd(v.cwd);
  if (!cwd.ok) return cwd;
  const out: ChatStartRequest = { cwd: cwd.value };
  const error = parseConfigFields(v, out);
  if (error) return { ok: false, error };
  if (v.resume !== undefined) {
    if (typeof v.resume !== "string" || !SESSION_PATTERN.test(v.resume))
      return { ok: false, error: "resume must be a session id" };
    out.resume = v.resume;
  }
  return { ok: true, value: out };
}

/** One image: a known type and base64 data within {@link CHAT_LIMITS.maxImageBase64}. */
export function parseChatImage(img: unknown): ChatParsed<ChatImage> {
  if (!isRecord(img) || unknownKey(img, ["mediaType", "data"], "image"))
    return { ok: false, error: "each image must be {mediaType, data}" };
  if (!(CHAT_IMAGE_TYPES as readonly unknown[]).includes(img.mediaType))
    return { ok: false, error: `image mediaType must be one of ${CHAT_IMAGE_TYPES.join(", ")}` };
  if (
    typeof img.data !== "string" ||
    img.data.length === 0 ||
    img.data.length > CHAT_LIMITS.maxImageBase64 ||
    !BASE64_PATTERN.test(img.data)
  )
    return { ok: false, error: "image data must be base64 within the size limit" };
  return { ok: true, value: { mediaType: img.mediaType as ChatImageType, data: img.data } };
}

export function parseChatInput(v: unknown): ChatParsed<ChatInput> {
  if (!isRecord(v)) return { ok: false, error: "input must be an object" };
  const extra = unknownKey(v, ["text", "images"], "input");
  if (extra) return { ok: false, error: extra };
  if (typeof v.text !== "string" || v.text.length > CHAT_LIMITS.maxInputText)
    return { ok: false, error: `text must be a string of at most ${CHAT_LIMITS.maxInputText} characters` };
  const out: ChatInput = { text: v.text };
  if (v.images !== undefined) {
    if (!Array.isArray(v.images) || v.images.length > CHAT_LIMITS.maxInputImages)
      return { ok: false, error: `images must be a list of at most ${CHAT_LIMITS.maxInputImages}` };
    const images: ChatImage[] = [];
    for (const img of v.images) {
      const parsed = parseChatImage(img);
      if (!parsed.ok) return parsed;
      images.push(parsed.value);
    }
    if (images.length > 0) out.images = images;
  }
  if (out.text.trim() === "" && out.images === undefined) return { ok: false, error: "input is empty" };
  return { ok: true, value: out };
}
