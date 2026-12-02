/**
 * Runs the Maomi chat panel's Claude sessions through the Claude Agent SDK (plan p-mwwxaoaechi5, card
 * m-mwwxaoae119u), for any host (extension, desktop). The SDK is injected (`loadSdk`), so core does not depend on it
 * and tests run with a fake.
 *
 * - One SDK `query()` per chat, in streaming-input mode: `send` pushes a user message into its input queue.
 * - Every SDK message is mapped (`sdkMap.ts`) and pushed as `chatEvent` through `post`, with a per-chat `seq`.
 * - Auth (decision X3): the SDK runs the user's installed `claude` (`claudePath`) and so the user's own login. This
 *   file never reads, stores or sends credentials. `authentication_failed` ends the chat in state `logged-out`.
 * - Claude Code's own system prompt and the user's settings (user, project, local: CLAUDE.md, hooks, MCP) load, so
 *   a chat behaves like a terminal or panel session.
 */
import { randomBytes } from "node:crypto";
import {
  CHAT_EFFORTS,
  CHAT_LIMITS,
  CHAT_MCP_STATUSES,
  type ChatCommand,
  type ChatMcpServer,
  type ChatMcpStatus,
  type ChatConfig,
  type ChatEffort,
  type ChatEvent,
  type ChatModelInfo,
  type ChatEventMessage,
  type ChatInput,
  type ChatPrompt,
  type ChatPromptAnswer,
  type ChatQuestion,
  type ChatStarted,
  type ChatStartRequest,
  type ChatState,
} from "./chatTypes.js";
import { mapSdkMessage, newSdkMapContext } from "./sdkMap.js";
import { mapContextUsage, mapUsageWindows } from "./sdkUsage.js";

/** The part of the SDK's `Query` the host uses. */
export interface ChatSdkQuery extends AsyncIterable<unknown> {
  interrupt(): Promise<unknown>;
  close(): void;
  getContextUsage?(opts?: { detail?: "summary" | "full" }): Promise<unknown>;
  supportedModels?(): Promise<unknown>;
  supportedCommands?(): Promise<unknown>;
  setModel?(model?: string): Promise<void>;
  setPermissionMode?(mode: string): Promise<unknown>;
  applyFlagSettings?(settings: Record<string, unknown>): Promise<void>;
  mcpServerStatus?(): Promise<unknown>;
  reconnectMcpServer?(serverName: string): Promise<void>;
  toggleMcpServer?(serverName: string, enabled: boolean): Promise<void>;
  stopTask?(taskId: string): Promise<void>;
  backgroundTasks?(toolUseId?: string): Promise<boolean>;
  /** Experimental in the SDK (it may change or go away): checked before each call. */
  usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET?(opts?: {
    skipBehaviors?: boolean;
  }): Promise<unknown>;
}

/**
 * The plan windows are read at most this often (each read asks claude.ai), so a burst of short turns does not
 * flood it; the context fill is read after every turn.
 */
export const CHAT_USAGE_MIN_INTERVAL_MS = 10_000;

/** During a long agent turn (one turn can run many tool calls) usage is also refreshed at most this often. */
export const CHAT_USAGE_LIVE_INTERVAL_MS = 5_000;

/** The part of `@anthropic-ai/claude-agent-sdk` the host uses. */
export interface ChatSdk {
  query(params: { prompt: AsyncIterable<unknown>; options: Record<string, unknown> }): ChatSdkQuery;
}

export interface ChatHostOptions {
  /** Loads the SDK (a dynamic import in the extension); called on the first `start`. */
  loadSdk: () => Promise<ChatSdk>;
  /** The user's `claude` binary; `undefined` = not found (start fails with a clear message). */
  claudePath: () => Promise<string | undefined>;
  /** Receives every `chatEvent`. */
  post: (message: ChatEventMessage) => void;
  /** Whether a folder may host a chat (the host's open workspace folders). Default: refuse all. */
  allowCwd: (cwd: string) => boolean;
  /** The environment the CLI runs with; default `process.env`. Session-scoped Claude Code variables are removed. */
  env?: () => NodeJS.ProcessEnv;
  log?: (level: "debug" | "warn", message: string) => void;
  /** Test hooks. */
  newId?: () => string;
  now?: () => number;
}

/** Thrown for a request the host refuses; the bridge answers it as the action's error. */
export class ChatError extends Error {
  constructor(
    readonly code:
      "unknown-chat" | "not-allowed" | "no-cli" | "too-many" | "closed" | "sdk-missing" | "unsupported",
    message: string,
  ) {
    super(message);
    this.name = "ChatError";
  }
}

/**
 * Variables a parent Claude Code session sets for its own children. A chat started from a host that runs inside a
 * Claude session (a terminal `code .`) must not inherit them, or the CLI would think it is that session's child.
 */
const SESSION_ENV_PREFIXES = ["CLAUDECODE", "CLAUDE_CODE_", "CLAUDE_PID"];
/** Kept although they match a prefix above: user configuration, not session state. */
const KEEP_ENV = new Set(["CLAUDE_CODE_USE_BEDROCK", "CLAUDE_CODE_USE_VERTEX", "CLAUDE_CODE_USE_FOUNDRY"]);

export function chatEnv(env: NodeJS.ProcessEnv): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(env)) {
    if (v === undefined) continue;
    if (!KEEP_ENV.has(k) && SESSION_ENV_PREFIXES.some((p) => k.startsWith(p))) continue;
    out[k] = v;
  }
  return out;
}

/** An async iterable the session loop reads user messages from; `push` after `end` is ignored. */
class InputQueue implements AsyncIterable<unknown> {
  private readonly items: unknown[] = [];
  private waiter: ((r: IteratorResult<unknown>) => void) | undefined;
  private ended = false;

  push(item: unknown): void {
    if (this.ended) return;
    if (this.waiter) {
      const w = this.waiter;
      this.waiter = undefined;
      w({ value: item, done: false });
    } else this.items.push(item);
  }

  end(): void {
    this.ended = true;
    if (this.waiter) {
      const w = this.waiter;
      this.waiter = undefined;
      w({ value: undefined, done: true });
    }
  }

  [Symbol.asyncIterator](): AsyncIterator<unknown> {
    return {
      next: () => {
        if (this.items.length > 0) return Promise.resolve({ value: this.items.shift(), done: false });
        if (this.ended) return Promise.resolve({ value: undefined, done: true });
        return new Promise((resolve) => (this.waiter = resolve));
      },
      return: () => {
        this.end();
        return Promise.resolve({ value: undefined, done: true });
      },
    };
  }
}

/** A `canUseTool` call waiting for the user. */
interface PendingPrompt {
  toolName: string;
  input: Record<string, unknown>;
  suggestions: unknown[];
  resolve: (result: Record<string, unknown>) => void;
}

interface Chat {
  id: string;
  seq: number;
  state: ChatState;
  input: InputQueue;
  query: ChatSdkQuery;
  sessionId?: string;
  prompts: Map<string, PendingPrompt>;
  /** When the plan windows were last read (0 = never). */
  usageAt: number;
  /** When usage was last read for any reason, to throttle reads during a turn. */
  liveAt: number;
  usageBusy: boolean;
  models?: Promise<ChatModelInfo[]>;
  commands?: Promise<ChatCommand[]>;
}

const MAX_COMMANDS = 200;

/** `supportedCommands()` rows for the composer's / list, sorted by name, one row per name. */
export function mapCommands(raw: unknown): ChatCommand[] {
  const byName = new Map<string, ChatCommand>();
  for (const r of Array.isArray(raw) ? raw.slice(0, MAX_COMMANDS) : []) {
    if (!r || typeof r !== "object") continue;
    const c = r as Record<string, unknown>;
    const name = text(c.name, 80).replace(/^\//, "");
    if (!name || /\s/.test(name) || byName.has(name)) continue;
    byName.set(name, { name, description: text(c.description, 300), argumentHint: text(c.argumentHint, 80) });
  }
  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
}

const MAX_MODELS = 16;
/** The CLI answers once it is up; a chat that never came up must not leave the picker loading forever. */
const MODELS_TIMEOUT_MS = 20_000;

function withTimeout<T>(p: Promise<T>, ms: number, message: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), ms);
  });
  return Promise.race([p, timeout]).finally(() => clearTimeout(timer));
}

/** `supportedModels()` rows for the picker; unknown rows and effort levels are dropped. */
export function mapModels(raw: unknown): ChatModelInfo[] {
  const out: ChatModelInfo[] = [];
  for (const r of Array.isArray(raw) ? raw.slice(0, MAX_MODELS) : []) {
    if (!r || typeof r !== "object") continue;
    const m = r as Record<string, unknown>;
    const value = text(m.value, CHAT_LIMITS.modelMax);
    if (!value) continue;
    const info: ChatModelInfo = {
      value,
      displayName: text(m.displayName, 80) || value,
      description: text(m.description, 200),
      efforts: (Array.isArray(m.supportedEffortLevels) ? m.supportedEffortLevels : []).filter(
        (e): e is ChatEffort => (CHAT_EFFORTS as readonly unknown[]).includes(e),
      ),
    };
    if (typeof m.supportsAutoMode === "boolean") info.autoMode = m.supportsAutoMode;
    const resolved = text(m.resolvedModel, CHAT_LIMITS.modelMax);
    if (resolved) info.resolvedModel = resolved;
    out.push(info);
  }
  return out;
}

/** `mcpServerStatus()` rows for the /mcp popover; rows without a name or with an unknown status are dropped. */
export function mapMcpServers(raw: unknown): ChatMcpServer[] {
  const out: ChatMcpServer[] = [];
  for (const r of Array.isArray(raw) ? raw.slice(0, CHAT_LIMITS.maxMcpServers) : []) {
    if (!r || typeof r !== "object") continue;
    const m = r as Record<string, unknown>;
    const name = text(m.name, CHAT_LIMITS.maxMcpName);
    const status = m.status as ChatMcpStatus;
    if (!name || !(CHAT_MCP_STATUSES as readonly unknown[]).includes(status)) continue;
    const server: ChatMcpServer = { name, status };
    if (Array.isArray(m.tools)) server.tools = m.tools.length;
    const error = text(m.error, 300);
    if (error) server.error = error;
    const scope = text(m.source, 40) || text(m.scope, 40);
    if (scope) server.scope = scope;
    out.push(server);
  }
  return out.sort((a, b) => a.name.localeCompare(b.name));
}

const PLAN_TOOL = "ExitPlanMode";
const QUESTION_TOOL = "AskUserQuestion";
const DENY_MESSAGE = "Denied in the Maomi chat.";

function text(v: unknown, max: number): string {
  return typeof v === "string" ? v.slice(0, max) : "";
}

/** The AskUserQuestion questions of a tool input, cleaned for display (unknown shapes give none). */
function questionsOf(input: Record<string, unknown>): ChatQuestion[] {
  const list = Array.isArray(input.questions) ? input.questions : [];
  const out: ChatQuestion[] = [];
  for (const raw of list.slice(0, 4)) {
    if (!raw || typeof raw !== "object") continue;
    const q = raw as Record<string, unknown>;
    const options = (Array.isArray(q.options) ? q.options : [])
      .slice(0, 6)
      .filter((o): o is Record<string, unknown> => !!o && typeof o === "object")
      .map((o) => ({ label: text(o.label, 200), description: text(o.description, 600) }))
      .filter((o) => o.label);
    const question = text(q.question, 600);
    if (question)
      out.push({ question, header: text(q.header, 40), multiSelect: q.multiSelect === true, options });
  }
  return out;
}

/** What the chat shows for one `canUseTool` call. */
export function chatPromptOf(
  id: string,
  toolName: string,
  input: Record<string, unknown>,
  opts: { suggestions?: unknown[]; title?: unknown; decisionReason?: unknown; blockedPath?: unknown },
  parentToolUseId?: string,
): ChatPrompt {
  let json = "{}";
  try {
    json = JSON.stringify(input);
  } catch {
    // keep {}
  }
  const kind = toolName === PLAN_TOOL ? "plan" : toolName === QUESTION_TOOL ? "question" : "tool";
  const prompt: ChatPrompt = {
    id,
    kind,
    toolName,
    input: json.slice(0, CHAT_LIMITS.maxToolInput),
    canAllowSession: Array.isArray(opts.suggestions) && opts.suggestions.length > 0,
  };
  if (text(opts.title, 300)) prompt.title = text(opts.title, 300);
  if (text(opts.decisionReason, CHAT_LIMITS.maxPromptReason))
    prompt.reason = text(opts.decisionReason, CHAT_LIMITS.maxPromptReason);
  if (text(opts.blockedPath, CHAT_LIMITS.pathMax))
    prompt.blockedPath = text(opts.blockedPath, CHAT_LIMITS.pathMax);
  if (kind === "plan") prompt.plan = text(input.plan, 20_000);
  if (kind === "question") prompt.questions = questionsOf(input);
  if (parentToolUseId) prompt.parentToolUseId = parentToolUseId;
  return prompt;
}

/**
 * The SDK `PermissionResult` for an answer. "Allow for this session" applies the SDK's suggested rules to the
 * session only (never written to a settings file); plan approval also sets the mode Claude continues in.
 */
export function chatPromptResult(
  pending: Pick<PendingPrompt, "toolName" | "input" | "suggestions">,
  answer: ChatPromptAnswer,
): Record<string, unknown> {
  const deny = { behavior: "deny", message: answer.message?.trim() || DENY_MESSAGE };
  switch (answer.decision) {
    case "deny":
      return deny;
    case "allow-once":
      return { behavior: "allow", updatedInput: pending.input };
    case "allow-session":
      return {
        behavior: "allow",
        updatedInput: pending.input,
        updatedPermissions: pending.suggestions
          .filter((s): s is Record<string, unknown> => !!s && typeof s === "object")
          .map((s) => ({ ...s, destination: "session" })),
      };
    case "plan-auto-edits":
    case "plan-manual":
      if (pending.toolName !== PLAN_TOOL) return deny;
      return {
        behavior: "allow",
        updatedInput: pending.input,
        updatedPermissions: [
          {
            type: "setMode",
            mode: answer.decision === "plan-auto-edits" ? "acceptEdits" : "default",
            destination: "session",
          },
        ],
      };
    case "answer":
      if (pending.toolName !== QUESTION_TOOL || !answer.answers) return deny;
      return { behavior: "allow", updatedInput: { ...pending.input, answers: { ...answer.answers } } };
  }
}

export class ChatHost {
  private readonly chats = new Map<string, Chat>();
  private sdk: Promise<ChatSdk> | undefined;
  private disposed = false;

  constructor(private readonly options: ChatHostOptions) {}

  /** Starts a chat; it waits in state `idle` for the first `send`. */
  async start(request: ChatStartRequest): Promise<ChatStarted> {
    if (this.disposed) throw new ChatError("closed", "The chat host is shut down.");
    if (!this.options.allowCwd(request.cwd))
      throw new ChatError("not-allowed", "Chats run only in a folder open in this window.");
    if (this.chats.size >= CHAT_LIMITS.maxSessions)
      throw new ChatError(
        "too-many",
        `At most ${CHAT_LIMITS.maxSessions} chats run at once; close one first.`,
      );
    const claudePath = await this.options.claudePath();
    if (!claudePath)
      throw new ChatError(
        "no-cli",
        "Claude Code is not installed: Maomi needs the `claude` command to run chats.",
      );
    let sdk: ChatSdk;
    try {
      sdk = await (this.sdk ??= this.options.loadSdk());
    } catch (err) {
      this.sdk = undefined;
      throw new ChatError(
        "sdk-missing",
        `The Claude Agent SDK could not load: ${String((err as Error)?.message ?? err)}`,
      );
    }

    const id = this.options.newId?.() ?? `c-${randomBytes(8).toString("hex")}`;
    const input = new InputQueue();
    const options: Record<string, unknown> = {
      cwd: request.cwd,
      pathToClaudeCodeExecutable: claudePath,
      env: chatEnv(this.options.env?.() ?? process.env),
      includePartialMessages: true,
      settingSources: ["user", "project", "local"],
      systemPrompt: { type: "preset", preset: "claude_code" },
      permissionMode: request.mode ?? "default",
    };
    if (request.model) options.model = request.model;
    if (request.effort) options.effort = request.effort;
    if (request.resume) options.resume = request.resume;

    // The chat's own dialog: the SDK asks only when no hook decided (lesson L75).
    let chat: Chat | undefined;
    options.canUseTool = (
      toolName: string,
      toolInput: Record<string, unknown>,
      opts: Record<string, unknown>,
    ) =>
      chat
        ? this.ask(chat, toolName, toolInput, opts)
        : Promise.resolve({ behavior: "deny", message: DENY_MESSAGE });

    const query = sdk.query({ prompt: input, options });
    chat = { id, seq: 0, state: "starting", input, query, prompts: new Map(), usageAt: 0, liveAt: 0, usageBusy: false };
    this.chats.set(id, chat);
    this.setState(chat, "idle");
    void this.run(chat);
    return { chatId: id };
  }

  /** Sends one user message; the answer streams as events. */
  async send(chatId: string, input: ChatInput): Promise<void> {
    const chat = this.live(chatId);
    const content: unknown[] = [];
    for (const img of input.images ?? [])
      content.push({ type: "image", source: { type: "base64", media_type: img.mediaType, data: img.data } });
    if (input.text.trim() !== "") content.push({ type: "text", text: input.text });
    chat.input.push({
      type: "user",
      message: { role: "user", content },
      parent_tool_use_id: null,
      session_id: chat.sessionId ?? "",
    });
    this.setState(chat, "working");
  }

  /**
   * Reads the usage now (context fill, plan windows) and pushes it as a `usage` event, so a chat that just opened or
   * resumed shows its strip before its first turn ends.
   */
  async usage(chatId: string): Promise<null> {
    await this.refreshUsage(this.live(chatId));
    return null;
  }

  /** The models the account offers, with their effort levels (asked once per chat). */
  async models(chatId: string): Promise<ChatModelInfo[]> {
    const chat = this.live(chatId);
    if (typeof chat.query.supportedModels !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot list models.");
    chat.models ??= withTimeout(
      chat.query.supportedModels(),
      MODELS_TIMEOUT_MS,
      "Claude did not list its models in time.",
    ).then(mapModels);
    try {
      return await chat.models;
    } catch (err) {
      chat.models = undefined;
      throw err;
    }
  }

  /** The slash commands the chat offers (asked once per chat). */
  async commands(chatId: string): Promise<ChatCommand[]> {
    const chat = this.live(chatId);
    if (typeof chat.query.supportedCommands !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot list commands.");
    chat.commands ??= withTimeout(
      chat.query.supportedCommands(),
      MODELS_TIMEOUT_MS,
      "Claude did not list its commands in time.",
    ).then(mapCommands);
    try {
      return await chat.commands;
    } catch (err) {
      chat.commands = undefined;
      throw err;
    }
  }

  /** Changes the model, effort or permission mode of a running chat; a `config` event confirms each change. */
  async configure(chatId: string, config: ChatConfig): Promise<void> {
    const chat = this.live(chatId);
    const q = chat.query;
    const need = (fn: unknown, what: string) => {
      if (typeof fn !== "function")
        throw new ChatError("unsupported", `This Claude Agent SDK cannot change the ${what}.`);
    };
    if (config.model !== undefined) need(q.setModel, "model");
    if (config.effort !== undefined) need(q.applyFlagSettings, "effort");
    if (config.mode !== undefined) need(q.setPermissionMode, "permission mode");
    const done: Extract<ChatEvent, { kind: "config" }> = { kind: "config" };
    try {
      if (config.model !== undefined) {
        await q.setModel!(config.model === "default" ? undefined : config.model);
        done.model = config.model;
      }
      if (config.effort !== undefined) {
        // Session-only flag layer: never written to the user's settings files.
        await q.applyFlagSettings!({ effortLevel: config.effort });
        done.effort = config.effort;
      }
      if (config.mode !== undefined) {
        await q.setPermissionMode!(config.mode);
        done.mode = config.mode;
      }
    } finally {
      if (Object.keys(done).length > 1) this.emit(chat, done);
    }
  }

  /** The running chat of a Claude session, if this host runs it (Agent HQ shows it in the Maomi panel). */
  chatOfSession(sessionId: string): string | undefined {
    for (const chat of this.chats.values()) if (chat.sessionId === sessionId) return chat.id;
    return undefined;
  }

  /** Stops the running turn; the chat stays open. Open prompts end as cancelled (denied). */
  async interrupt(chatId: string): Promise<void> {
    const chat = this.live(chatId);
    if (chat.state !== "working") return;
    this.cancelPrompts(chat);
    await chat.query.interrupt();
  }

  /** The chat's MCP servers with their status (read fresh each time: a reconnect changes it). */
  async mcpStatus(chatId: string): Promise<ChatMcpServer[]> {
    const q = this.live(chatId).query;
    if (typeof q.mcpServerStatus !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot list MCP servers.");
    return mapMcpServers(
      await withTimeout(
        q.mcpServerStatus(),
        MODELS_TIMEOUT_MS,
        "Claude did not list its MCP servers in time.",
      ),
    );
  }

  /** Reconnects one MCP server (after a rebuild of its code, say). */
  async mcpReconnect(chatId: string, server: string): Promise<void> {
    const q = this.live(chatId).query;
    if (typeof q.reconnectMcpServer !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot reconnect MCP servers.");
    await withTimeout(
      q.reconnectMcpServer(server),
      MODELS_TIMEOUT_MS,
      `${server} did not reconnect in time.`,
    );
  }

  /** Turns one MCP server on or off for this chat. */
  async mcpToggle(chatId: string, server: string, enabled: boolean): Promise<void> {
    const q = this.live(chatId).query;
    if (typeof q.toggleMcpServer !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot turn MCP servers on or off.");
    await withTimeout(
      q.toggleMcpServer(server, enabled),
      MODELS_TIMEOUT_MS,
      `${server} did not change in time.`,
    );
  }

  /** Stops one of the chat's background tasks (the SDK's `stopTask`); its `tasks` event drops it. */
  async stopTask(chatId: string, taskId: string): Promise<void> {
    const q = this.live(chatId).query;
    if (typeof q.stopTask !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot stop background tasks.");
    await q.stopTask(taskId);
  }

  /**
   * Moves a running foreground call to the background (Ctrl+B; the SDK's `backgroundTasks`): the one `toolUseId`
   * started, or every foreground task without one. False when `toolUseId` matched no foreground task.
   */
  async backgroundTask(chatId: string, toolUseId?: string): Promise<boolean> {
    const chat = this.live(chatId);
    if (chat.state !== "working") return false;
    const q = chat.query;
    if (typeof q.backgroundTasks !== "function")
      throw new ChatError("unsupported", "This Claude Agent SDK cannot move tasks to the background.");
    return q.backgroundTasks(toolUseId);
  }

  /** Answers one of the chat's own prompts. An unknown or already answered prompt is a no-op. */
  async answerPrompt(chatId: string, promptId: string, answer: ChatPromptAnswer): Promise<void> {
    const chat = this.live(chatId);
    const pending = chat.prompts.get(promptId);
    if (!pending) return;
    chat.prompts.delete(promptId);
    const result = chatPromptResult(pending, answer);
    pending.resolve(result);
    this.emit(chat, {
      kind: "promptDone",
      id: promptId,
      outcome: result.behavior === "allow" ? "allowed" : "denied",
    });
  }

  /** `canUseTool`: show the prompt and wait for the answer, a stop, or the SDK's own abort. */
  private ask(
    chat: Chat,
    toolName: string,
    input: Record<string, unknown>,
    opts: Record<string, unknown>,
  ): Promise<Record<string, unknown>> {
    const id = `p-${randomBytes(6).toString("hex")}`;
    const parent = typeof opts.parentToolUseId === "string" ? opts.parentToolUseId : undefined;
    const prompt = chatPromptOf(id, toolName, input ?? {}, opts, parent);
    return new Promise((resolve) => {
      chat.prompts.set(id, {
        toolName,
        input: input ?? {},
        suggestions: Array.isArray(opts.suggestions) ? opts.suggestions : [],
        resolve,
      });
      const signal = opts.signal as AbortSignal | undefined;
      signal?.addEventListener(
        "abort",
        () => {
          if (!chat.prompts.delete(id)) return;
          resolve({ behavior: "deny", message: DENY_MESSAGE });
          this.emit(chat, { kind: "promptDone", id, outcome: "cancelled" });
        },
        { once: true },
      );
      this.emit(chat, { kind: "prompt", prompt });
    });
  }

  private cancelPrompts(chat: Chat): void {
    for (const [id, p] of chat.prompts) {
      p.resolve({ behavior: "deny", message: DENY_MESSAGE, interrupt: true });
      this.emit(chat, { kind: "promptDone", id, outcome: "cancelled" });
    }
    chat.prompts.clear();
  }

  /** Ends a chat and its CLI process. Closing an unknown or closed chat is a no-op. */
  async close(chatId: string): Promise<void> {
    const chat = this.chats.get(chatId);
    if (!chat) return;
    this.finish(chat, "closed");
  }

  dispose(): void {
    this.disposed = true;
    for (const chat of this.chats.values()) this.finish(chat, "closed");
  }

  /** A running chat; ended chats leave the map in {@link finish}, so their ids answer `unknown-chat`. */
  private live(chatId: string): Chat {
    const chat = this.chats.get(chatId);
    if (!chat) throw new ChatError("unknown-chat", "That chat is not running; start a new one.");
    return chat;
  }

  private async run(chat: Chat): Promise<void> {
    const ctx = newSdkMapContext();
    try {
      for await (const raw of chat.query) {
        const mapped = mapSdkMessage(raw, ctx);
        if (mapped.sessionId) chat.sessionId = mapped.sessionId;
        for (const event of mapped.events) this.emit(chat, event);
        if (mapped.signal === "logged-out") {
          this.finish(
            chat,
            "logged-out",
            "You're logged out of Claude Code. Run `claude`, then `/login`, and retry.",
          );
          return;
        }
        if (mapped.signal === "turn-end") {
          if (chat.state === "working") this.setState(chat, "idle");
          void this.refreshUsage(chat);
        } else if (chat.state === "working" && (raw as { type?: unknown })?.type === "user") {
          // A tool result came back mid-turn: the context grew, and the turn may go on for a long time.
          const now = (this.options.now ?? Date.now)();
          if (now - chat.liveAt >= CHAT_USAGE_LIVE_INTERVAL_MS) void this.refreshUsage(chat);
        }
      }
      this.finish(chat, "closed");
    } catch (err) {
      // After logged-out or close the SDK throws too ("Not logged in", aborted): the state already says why.
      if (chat.state === "logged-out" || chat.state === "closed") return;
      const message = String((err as Error)?.message ?? err).slice(0, CHAT_LIMITS.maxErrorText);
      this.options.log?.("warn", `Chat ${chat.id} ended with an error: ${message}`);
      this.finish(chat, "error", message);
    }
  }

  /**
   * Reads the context fill and (throttled) the plan windows, and pushes them as one `usage` event. Either call may
   * be missing from an older SDK or fail; the strip then keeps the rate-limit events and the status line values.
   */
  private async refreshUsage(chat: Chat): Promise<void> {
    if (chat.usageBusy) return;
    chat.usageBusy = true;
    chat.liveAt = (this.options.now ?? Date.now)();
    const q = chat.query;
    const event: Extract<ChatEvent, { kind: "usage" }> = { kind: "usage" };
    try {
      if (typeof q.getContextUsage === "function") {
        try {
          const context = mapContextUsage(await q.getContextUsage({ detail: "summary" }));
          if (context) event.context = context;
        } catch (err) {
          this.options.log?.(
            "debug",
            `Chat ${chat.id} context usage: ${String((err as Error)?.message ?? err)}`,
          );
        }
      }
      const now = (this.options.now ?? Date.now)();
      const usage = q.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET;
      if (typeof usage === "function" && now - chat.usageAt >= CHAT_USAGE_MIN_INTERVAL_MS) {
        chat.usageAt = now;
        try {
          const windows = mapUsageWindows(await usage.call(q, { skipBehaviors: true }));
          if (windows) event.windows = windows;
        } catch (err) {
          this.options.log?.("debug", `Chat ${chat.id} usage: ${String((err as Error)?.message ?? err)}`);
        }
      }
    } finally {
      chat.usageBusy = false;
    }
    if (!this.chats.has(chat.id)) return;
    if (event.context || event.windows) this.emit(chat, event);
  }

  private finish(chat: Chat, state: "closed" | "logged-out" | "error", message?: string): void {
    if (chat.state === "closed" || chat.state === "logged-out" || chat.state === "error") return;
    this.cancelPrompts(chat);
    this.setState(chat, state, message);
    chat.input.end();
    try {
      chat.query.close();
    } catch (err) {
      this.options.log?.("debug", `Chat ${chat.id} close: ${String((err as Error)?.message ?? err)}`);
    }
    this.chats.delete(chat.id);
  }

  private setState(chat: Chat, state: ChatState, message?: string): void {
    if (chat.state === state && message === undefined) return;
    chat.state = state;
    this.emit(chat, message === undefined ? { kind: "state", state } : { kind: "state", state, message });
  }

  private emit(chat: Chat, event: ChatEvent): void {
    chat.seq += 1;
    try {
      this.options.post({ type: "chatEvent", chatId: chat.id, seq: chat.seq, event });
    } catch (err) {
      this.options.log?.("warn", `Chat event post failed: ${String((err as Error)?.message ?? err)}`);
    }
  }
}
