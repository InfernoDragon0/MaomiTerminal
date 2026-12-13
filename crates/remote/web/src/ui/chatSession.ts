/**
 * The chat panel's state for one SDK chat (plan p-mwwxaoaechi5, card m-mwwxaoafqpkg): `chatEvent` pushes folded by
 * {@link applyChatEvent} (pure, tested) and the actions to start, send, stop and close ({@link useChatSession}).
 *
 * The finished conversation comes from the session's transcript (the timeline pages it like any session); this
 * state adds what the transcript does not hold yet or at all: the reply being written, the running tools, images of
 * tool results, the turn's end and the chat's state. Memory only, like the timeline (D105).
 */
import type {
  ChatConfig,
  ChatContextUsage,
  ChatEffort,
  ChatEventMessage,
  ChatImage,
  ChatMode,
  ChatPrompt,
  ChatPromptAnswer,
  ChatResultImage,
  ChatModelInfo,
  ChatModelUsage,
  ChatState,
  ChatTask,
  ChatUsageWindow,
} from "@maomi/core";
import { CHAT_MODES, rateLimitWindow } from "@maomi/core";
import { inject, onScopeDispose, provide, reactive, type InjectionKey } from "vue";
import type { LocalMessage } from "./chatTimeline.js";
import { errorText, type Maomi } from "./composables.js";

export interface ChatTurnEnd {
  at: number;
  ok: boolean;
  durationMs: number;
  tokens: number;
  errors: string[];
}

/** A running foreground shell call: its tool, the line to show (description or command) and when it started. */
export interface ChatShell {
  name: string;
  label: string;
  at: number;
}

const SHELL_TOOLS: ReadonlySet<string> = new Set(["Bash", "PowerShell"]);

function shellLabel(inputJson: string): string {
  try {
    const v: unknown = JSON.parse(inputJson);
    const r = v && typeof v === "object" ? (v as Record<string, unknown>) : {};
    const d = typeof r.description === "string" ? r.description : "";
    const c = typeof r.command === "string" ? r.command : "";
    return (d || c).trim() || "A command";
  } catch {
    return "A command";
  }
}

export interface ChatSessionState {
  chatId: string | null;
  /** `none` before a chat starts. */
  state: ChatState | "none";
  /** Why the chat ended (error, logged out) or why an action failed. */
  message: string;
  sessionId: string | null;
  cwd: string;
  model: string;
  /** Messages sent from the panel; the timeline drops each once the transcript has it. */
  local: LocalMessage[];
  /** The main thread's reply while it streams; cleared when the full message arrives. */
  streaming: { messageId: string; text: string } | null;
  /**
   * Finished main-thread replies (newest last, at most {@link MAX_REPLIES}). The panel shows each until the
   * transcript has it, so a reply never blinks out between its full message and the transcript re-read.
   */
  replies: { messageId: string; text: string }[];
  /** Images of tool results, by `tool_use` id (the transcript keeps no image data). */
  images: Record<string, ChatResultImage[]>;
  /** Main-thread tool calls without a result yet: id → progress phrase. */
  running: Record<string, string>;
  /** Running foreground Bash / PowerShell calls of the main thread, by `tool_use` id (Ctrl+B moves them). */
  shells: Record<string, ChatShell>;
  /** The chat's live background tasks (replaced by each `tasks` event; empty once the CLI process ends). */
  tasks: ChatTask[];
  /** The chat's own prompts waiting for the user (oldest first). */
  prompts: ChatPrompt[];
  /**
   * Prompts answered or ended lately, with when. Their Agent HQ twins stay pending until the host sees the call
   * settled; (kept from the original; nothing hides a twin on this page).
   */
  settled: { prompt: ChatPrompt; at: number }[];
  /** The progress line ("Reading usage.ts…"); empty when idle. */
  activity: string;
  lastTurn: ChatTurnEnd | null;
  /** Lifetime of the prompt cache the last writing turn made (the cache timer counts from `lastTurn.at`). */
  cacheTtlMs: number | null;
  costUsd: number;
  rateLimits: Record<string, { status: string; utilization?: number; resetsAt?: number }>;
  /** Plan windows by id, from the usage call or (between reads) the rate-limit events. */
  windows: Record<string, ChatUsageWindow>;
  context: ChatContextUsage | null;
  /** The session's tokens and cost per model, from the last turn's end (running totals). */
  modelUsage: ChatModelUsage[];
  /** Effort picked in the panel; `null` = the CLI's default. */
  effort: ChatEffort | null;
  /** The permission mode the chat runs in (from `init`, then each change). */
  mode: ChatMode;
  /** The account's models (`chatModels`), once asked. */
  models: ChatModelInfo[] | null;
  /** The effort the user saved in Claude Code (from the cached model list); `null` = none saved or unknown. */
  defaultEffort: ChatEffort | null;
  /** Bumped when the transcript gained something: the timeline re-reads its newest page. */
  transcriptTick: number;
  lastSeq: number;
}

/** Finished replies kept for the gap before the transcript has them. */
const MAX_REPLIES = 20;

/** Squashed text for comparing a reply with the transcript's (which may cut or re-space it). */
function squashText(t: string): string {
  return (
    t
      // Slash command output: the transcript notice drops the stdout tags and terminal colour codes.
      .replace(/<\/?local-command-(?:stdout|stderr)>/g, "")
      // eslint-disable-next-line no-control-regex
      .replace(/\u001b\[[0-9;]*m/g, "")
      .replace(/\s+/g, " ")
      .trim()
  );
}

/**
 * The replies the transcript does not show yet. The transcript's assistant entries may be cut previews, so a reply
 * counts as shown when one of them starts with the same (squashed) text, or the reply starts with theirs.
 */
export function unshownReplies(
  replies: readonly { messageId: string; text: string }[],
  transcriptTexts: readonly string[],
): { messageId: string; text: string }[] {
  const shown = transcriptTexts.map(squashText).filter(Boolean);
  return replies.filter((r) => {
    const t = squashText(r.text);
    return !shown.some((x) => x.startsWith(t.slice(0, 200)) || t.startsWith(x.slice(0, 200)));
  });
}

/** A window update without a value (an event that carries only a status) keeps the value known before. */
function keepKnown(w: ChatUsageWindow, prev: ChatUsageWindow | undefined): ChatUsageWindow {
  if (!prev) return w;
  const out = { ...w };
  if (out.percent === null) out.percent = prev.percent;
  if (out.resetsAt === undefined && prev.resetsAt !== undefined) out.resetsAt = prev.resetsAt;
  return out;
}

export function emptyChatState(): ChatSessionState {
  return {
    chatId: null,
    state: "none",
    message: "",
    sessionId: null,
    cwd: "",
    model: "",
    local: [],
    streaming: null,
    replies: [],
    images: {},
    running: {},
    shells: {},
    tasks: [],
    prompts: [],
    settled: [],
    activity: "",
    lastTurn: null,
    cacheTtlMs: null,
    costUsd: 0,
    rateLimits: {},
    windows: {},
    context: null,
    modelUsage: [],
    effort: null,
    mode: "default",
    models: null,
    defaultEffort: null,
    transcriptTick: 0,
    lastSeq: 0,
  };
}

function baseName(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}

/** How long a settled prompt keeps hiding its twin (the host drops a settled request within a few refreshes). */
const SETTLED_KEEP_MS = 120_000;
const MAX_SETTLED = 20;

/** Moves prompts out of the waiting list into {@link ChatSessionState.settled} (mutates). */
export function settlePrompts(s: ChatSessionState, prompts: readonly ChatPrompt[], now: number): void {
  if (prompts.length === 0) return;
  const ids = new Set(prompts.map((p) => p.id));
  s.prompts = s.prompts.filter((p) => !ids.has(p.id));
  s.settled = [
    ...s.settled.filter((x) => now - x.at < SETTLED_KEEP_MS && !ids.has(x.prompt.id)),
    ...prompts.map((prompt) => ({ prompt, at: now })),
  ].slice(-MAX_SETTLED);
}

/** "Reading usage.ts…" from a tool call's name and input JSON. */
export function toolPhrase(name: string, inputJson: string): string {
  let input: Record<string, unknown> = {};
  try {
    const parsed: unknown = JSON.parse(inputJson);
    if (parsed && typeof parsed === "object") input = parsed as Record<string, unknown>;
  } catch {
    // a cut input: the name alone
  }
  const str = (k: string) => (typeof input[k] === "string" ? (input[k] as string) : "");
  const file = baseName(str("file_path") || str("notebook_path") || str("path"));
  switch (name) {
    case "Read":
      return file ? `Reading ${file}…` : "Reading…";
    case "Edit":
    case "MultiEdit":
    case "Write":
    case "NotebookEdit":
      return file ? `Editing ${file}…` : "Editing…";
    case "Bash":
    case "PowerShell": {
      // The description is already a phrase ("Run the core tests"); a bare command gets "Running".
      const cut = (t: string) => (t.length > 48 ? `${t.slice(0, 47)}…` : `${t}…`);
      if (str("description")) return cut(str("description"));
      return str("command") ? `Running ${cut(str("command"))}` : "Running a command…";
    }
    case "Grep":
    case "Glob":
      return "Searching the code…";
    case "WebSearch":
    case "WebFetch":
      return "Searching the web…";
    case "Agent":
    case "Task":
      return str("description") ? `Subagent: ${str("description")}…` : "Running a subagent…";
    default:
      return name.startsWith("mcp__") ? `Using ${name.split("__").slice(1).join(" ")}…` : `Using ${name}…`;
  }
}

function activityOf(s: ChatSessionState): string {
  if (s.state !== "working") return "";
  if (s.prompts.length > 0) return "Waiting for you…";
  const tools = Object.values(s.running);
  if (tools.length > 0) return tools[tools.length - 1]!;
  return s.streaming ? "Writing…" : "Thinking…";
}

/** Folds one push into the state (mutates). Pushes of another chat or an old `seq` are ignored. */
export function applyChatEvent(s: ChatSessionState, msg: ChatEventMessage, now: number): void {
  if (msg.chatId !== s.chatId || msg.seq <= s.lastSeq) return;
  s.lastSeq = msg.seq;
  const e = msg.event;
  switch (e.kind) {
    case "state":
      s.state = e.state;
      if (e.message !== undefined) s.message = e.message;
      if (e.state !== "working") {
        s.running = {};
        s.shells = {};
        s.streaming = null;
        settlePrompts(s, s.prompts, now);
      }
      // The task list is per CLI process: it starts empty again when the process ends.
      if (e.state !== "working" && e.state !== "idle") s.tasks = [];
      if (e.state === "idle" || e.state === "closed") s.transcriptTick++;
      break;
    case "init":
      s.sessionId = e.sessionId;
      if (e.model) s.model = e.model;
      if ((CHAT_MODES as readonly string[]).includes(e.permissionMode)) s.mode = e.permissionMode as ChatMode;
      if (e.cwd) s.cwd = e.cwd;
      s.transcriptTick++;
      break;
    case "textDelta":
      if (e.parentToolUseId) break;
      if (!s.streaming || s.streaming.messageId !== e.messageId)
        s.streaming = { messageId: e.messageId, text: "" };
      s.streaming.text += e.text;
      break;
    case "assistant":
      if (!e.parentToolUseId) {
        if (s.streaming?.messageId === e.messageId) s.streaming = null;
        for (const b of e.blocks) {
          if (b.type !== "toolUse") continue;
          s.running[b.id] = toolPhrase(b.name, b.input);
          if (SHELL_TOOLS.has(b.name)) s.shells[b.id] = { name: b.name, label: shellLabel(b.input), at: now };
        }
        const text = e.blocks
          .filter((b) => b.type === "text")
          .map((b) => (b as { text: string }).text)
          .join("\n\n");
        if (text) {
          s.replies.push({ messageId: e.messageId, text });
          if (s.replies.length > MAX_REPLIES) s.replies.splice(0, s.replies.length - MAX_REPLIES);
        }
      }
      if (e.model && !e.parentToolUseId) s.model = e.model;
      s.transcriptTick++;
      break;
    case "toolResult":
      delete s.running[e.toolUseId];
      delete s.shells[e.toolUseId];
      if (e.images.length > 0) s.images[e.toolUseId] = e.images;
      s.transcriptTick++;
      break;
    case "prompt":
      if (!s.prompts.some((p) => p.id === e.prompt.id)) s.prompts.push(e.prompt);
      break;
    case "promptDone":
      settlePrompts(
        s,
        s.prompts.filter((p) => p.id === e.id),
        now,
      );
      break;
    case "rateLimit": {
      const r: { status: string; utilization?: number; resetsAt?: number } = { status: e.status };
      if (e.utilization !== undefined) r.utilization = e.utilization;
      if (e.resetsAt !== undefined) r.resetsAt = e.resetsAt;
      s.rateLimits[e.window] = r;
      const w = rateLimitWindow(e.window, e.utilization, e.resetsAt);
      if (w) s.windows[w.id] = keepKnown(w, s.windows[w.id]);
      break;
    }
    case "usage":
      if (e.context) s.context = e.context;
      // A full read replaces the rows: a per-model row the server stopped listing goes away.
      if (e.windows)
        s.windows = Object.fromEntries(e.windows.map((w) => [w.id, keepKnown(w, s.windows[w.id])]));
      break;
    case "retry":
      break;
    case "tasks":
      s.tasks = e.tasks;
      break;
    case "config":
      if (e.model !== undefined) s.model = e.model;
      if (e.effort !== undefined) s.effort = e.effort;
      if (e.mode !== undefined) s.mode = e.mode;
      break;
    case "turnEnd":
      s.lastTurn = {
        at: now,
        ok: e.ok,
        durationMs: e.durationMs,
        tokens: e.models.reduce(
          (t, m) => t + m.inputTokens + m.outputTokens + m.cacheReadTokens + m.cacheWriteTokens,
          0,
        ),
        errors: e.errors,
      };
      if (e.cacheTtlMs !== undefined) s.cacheTtlMs = e.cacheTtlMs;
      s.costUsd = e.costUsd;
      if (e.models.length > 0) s.modelUsage = e.models;
      s.transcriptTick++;
      break;
  }
  s.activity = activityOf(s);
}

const CHAT_IMAGES: InjectionKey<(toolUseId: string) => ChatResultImage[] | undefined> =
  Symbol("maomi-chat-images");

/** Lets the timeline's tool rows under this component show the images their results carried. */
export function provideChatImages(images: (toolUseId: string) => ChatResultImage[] | undefined): void {
  provide(CHAT_IMAGES, images);
}

/** The images lookup, inside the chat panel (else `null`: the Agent HQ timeline has no image data). */
export function useChatImages(): ((toolUseId: string) => ChatResultImage[] | undefined) | null {
  return inject(CHAT_IMAGES, null);
}

const CHAT_SHELLS: InjectionKey<(toolUseId: string) => Promise<boolean>> = Symbol("maomi-chat-shells");

/** Lets the timeline's running shell rows offer Background (Ctrl+B) for their own call. */
export function provideChatBackground(background: (toolUseId: string) => Promise<boolean>): void {
  provide(CHAT_SHELLS, background);
}

/** The Background action, inside the chat panel (else `null`). */
export function useChatBackground(): ((toolUseId: string) => Promise<boolean>) | null {
  return inject(CHAT_SHELLS, null);
}

/** The panel a chat attaches to (the desktop owns the chat; `chatStart` only subscribes). */
export interface ChatPanelRef {
  id: string;
  chatId: string;
  cwd: string;
  sessionId?: string;
}

export interface ChatSession {
  state: ChatSessionState;
  /**
   * Attaches to the desktop's chat of `panel` from an empty state: `chatStart` subscribes this socket, and the
   * server replays the sticky and turn events. Call again after a reconnect.
   */
  attach(panel: ChatPanelRef): Promise<boolean>;
  send(text: string, images?: ChatImage[]): Promise<boolean>;
  interrupt(): Promise<void>;
  close(): Promise<void>;
  /** Answers one of the chat's own prompts (it leaves the list at once; the host confirms with `promptDone`). */
  answer(promptId: string, answer: ChatPromptAnswer): Promise<void>;
  /** Changes the running chat's model, effort or mode (a `config` event confirms it). */
  configure(config: ChatConfig): Promise<boolean>;
  /**
   * Fills `state.models` and `state.defaultEffort` from the host's cached list when the panel has none yet (no chat
   * needed). Resolves once the cache answered.
   */
  loadCachedModels(): Promise<void>;
  /** Asks the running chat for its models (once per chat) and replaces `state.models` with the answer. */
  loadModels(): Promise<void>;
  /** Stops one background task (the next `tasks` event drops it). */
  stopTask(taskId: string): Promise<void>;
  /** Ctrl+B: moves the running shell call `toolUseId` to the background, or every foreground call without it. */
  backgroundTask(toolUseId?: string): Promise<boolean>;
}

/** One chat's state and actions; listens to `chatEvent` pushes while the calling scope lives (closes on dispose). */
export function useChatSession(m: Maomi, now: () => number = Date.now): ChatSession {
  const state = reactive(emptyChatState()) as ChatSessionState;
  /** The chat `chatModels` was asked of; the account's models outlive a chat, so `state.models` alone cannot say. */
  let modelsAskedFor: string | null = null;

  const off = m.client.onMessage((msg) => {
    if (msg.type === "chatEvent") applyChatEvent(state, msg, now());
    // The server dropped events (replay overflow) or the desktop user sent a message: re-read the transcript.
    else if (msg.type === "chatResync" && msg.chatId === state.chatId) state.transcriptTick++;
  });

  /** Bumped by each attach: an answer of an older attach is ignored. */
  let attachSeq = 0;
  async function attach(panel: ChatPanelRef): Promise<boolean> {
    const mine = ++attachSeq;
    // Every attach starts empty (replay rule): the account's models outlive it.
    Object.assign(state, emptyChatState(), {
      models: state.models,
      defaultEffort: state.defaultEffort,
      state: "starting",
      cwd: panel.cwd,
      sessionId: panel.sessionId ?? null,
      // Events that follow the answer carry this id: set it before asking so none is dropped.
      chatId: panel.chatId,
    });
    modelsAskedFor = null;
    try {
      const { chatId } = await m.client.call("chatStart", { panel: panel.id });
      if (mine !== attachSeq) return false;
      state.chatId = chatId;
      // A pane that has not run yet replays no `state` event: it is idle until sent to.
      if (state.state === "starting") state.state = "idle";
      return true;
    } catch (err) {
      if (mine !== attachSeq) return false;
      state.chatId = null;
      state.state = "error";
      state.message = errorText(err);
      return false;
    }
  }

  async function send(text: string, images?: ChatImage[]): Promise<boolean> {
    const id = state.chatId;
    if (!id) return false;
    state.local.push({ at: now(), text, queued: false });
    // Plain copies: images held in reactive state are Vue proxies, which postMessage cannot clone.
    const plain = (images ?? []).map((i) => ({ mediaType: i.mediaType, data: i.data }));
    try {
      await m.client.call("chatSend", id, plain.length ? { text, images: plain } : { text });
      return true;
    } catch (err) {
      state.local.pop();
      state.message = errorText(err);
      return false;
    }
  }

  async function interrupt(): Promise<void> {
    if (!state.chatId) return;
    try {
      await m.client.call("chatInterrupt", state.chatId);
    } catch (err) {
      state.message = errorText(err);
    }
  }

  async function close(): Promise<void> {
    const id = state.chatId;
    if (!id) return;
    state.chatId = null;
    try {
      await m.client.call("chatClose", id);
    } catch {
      // ended already
    }
  }

  async function answer(promptId: string, a: ChatPromptAnswer): Promise<void> {
    const id = state.chatId;
    if (!id) return;
    const before = state.prompts;
    const settledBefore = state.settled;
    settlePrompts(
      state,
      before.filter((p) => p.id === promptId),
      now(),
    );
    try {
      await m.client.call("chatAnswerPrompt", id, promptId, a);
    } catch (err) {
      state.prompts = before;
      state.settled = settledBefore;
      state.message = errorText(err);
    }
  }

  async function configure(config: ChatConfig): Promise<boolean> {
    const id = state.chatId;
    if (!id) return false;
    try {
      await m.client.call("chatConfigure", id, config);
      return true;
    } catch (err) {
      state.message = errorText(err);
      return false;
    }
  }

  async function loadCachedModels(): Promise<void> {
    if (state.models) return;
    try {
      const cache = await m.client.call("chatModelsCached");
      if (cache && !state.models) {
        state.models = cache.models;
        state.defaultEffort = cache.defaultEffort ?? null;
      }
    } catch {
      // No cache is not an error: the picker asks the chat instead.
    }
  }

  async function loadModels(): Promise<void> {
    const id = state.chatId;
    if (!id || modelsAskedFor === id) return;
    modelsAskedFor = id;
    try {
      const models = await m.client.call("chatModels", id);
      if (state.chatId === id) state.models = models;
    } catch (err) {
      if (modelsAskedFor === id) modelsAskedFor = null;
      state.message = errorText(err);
    }
  }

  async function stopTask(taskId: string): Promise<void> {
    const id = state.chatId;
    if (!id) return;
    try {
      await m.client.call("chatStopTask", id, taskId);
    } catch (err) {
      state.message = errorText(err);
    }
  }

  async function backgroundTask(toolUseId?: string): Promise<boolean> {
    const id = state.chatId;
    if (!id || state.state !== "working") return false;
    try {
      return await m.client.call(
        "chatBackgroundTask",
        ...((toolUseId ? [id, toolUseId] : [id]) as [string, string?]),
      );
    } catch (err) {
      state.message = errorText(err);
      return false;
    }
  }

  onScopeDispose(() => {
    off();
    void close();
  });

  return {
    state,
    attach,
    send,
    interrupt,
    close,
    answer,
    configure,
    loadCachedModels,
    loadModels,
    stopTask,
    backgroundTask,
  };
}
