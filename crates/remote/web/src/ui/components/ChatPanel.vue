<script setup lang="ts">
/**
 * The Maomi chat panel (plan p-mwwxaoaechi5, card m-mwwxaoafqpkg; mockup `chat-panel` v15): Claude runs in
 * `cwd` through the Agent SDK on the user's own `claude` and login (decision X3), shown in the session view.
 *
 * - The chat starts with the first message, or when the model picker opens (it asks the running CLI for the models).
 * - Session controls (card m-mwwxaoaf7jqd): the state-coloured session bar (new session, resume this folder's idle
 *   sessions, show running ones), the model + effort picker and the mode, both changeable mid-chat.
 * - The conversation is the session's transcript, paged and drawn by the Agent HQ timeline ({@link ChatTimeline});
 *   each event that adds to the transcript pokes a re-read. On top: the reply while it streams, the progress
 *   line ("Reading usage.ts…"), images of tool results under their rows, and "Done" with the last turn's numbers.
 * - Logged out: the user logs in in a terminal the panel opens (`chatOpenLogin`), then retries. No login form.
 */
import {
  CHAT_EFFORTS,
  CHAT_MODES,
  formatTokens,
  shortModelName,
  type ChatCommand,
  type ChatEffort,
  type ChatImage,
  type ChatMode,
  type Panel,
  type Subagent,
  type TranscriptSubagentEntry,
} from "@maomi/core";
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  cacheChangeWarning,
  currentModel,
  sessionBar,
  type CacheKey,
  type ChatStatus,
} from "../chatControls.js";
import { contextKey, contextText } from "../composerSuggest.js";
import { pushToast } from "../state.js";
import { provideChatBackground, provideChatImages, unshownReplies, useChatSession } from "../chatSession.js";
import { hm, shortSecs } from "../chatTimeline.js";
import { safeCall, useMaomi, useNow } from "../composables.js";
import { cacheTimer, contextRow, sessionTotals, usageRows } from "../chatUsage.js";
import { useTranscriptPages } from "../transcriptPages.js";
import { clip } from "../view.js";
import ChatComposer from "./ChatComposer.vue";
import ChatModeIcon from "./ChatModeIcon.vue";
import ChatMcpPanel from "./ChatMcpPanel.vue";
import ChatModelPicker from "./ChatModelPicker.vue";
import ChatPromptPanel from "./ChatPromptPanel.vue";
import ChatPlansMenu from "./ChatPlansMenu.vue";
import ChatSessionMenu from "./ChatSessionMenu.vue";
import ChatShellStrip from "./ChatShellStrip.vue";
import ChatSubagentStrip from "./ChatSubagentStrip.vue";
import SubagentThread from "./SubagentThread.vue";
import ChatTimeline from "./ChatTimeline.vue";
import ChatUsageStrip from "./ChatUsageStrip.vue";
import MarkdownText from "./MarkdownText.vue";
import ChatLiveText from "./ChatLiveText.vue";

const props = defineProps<{
  /** The desktop panel this page attaches to (the desktop owns the chat). */
  panel: Panel;
}>();
const emit = defineEmits<{
  status: [status: ChatStatus];
  /** Back to the panel list. */
  back: [];
}>();

const m = useMaomi();
const now = useNow(1000);
const chat = useChatSession(m);
const s = chat.state;
// The mode last picked here, remembered per viewer: new and resumed chats start in it (not always Ask).
const MODE_KEY = "maomi.chat.mode";
function savedMode(): ChatMode {
  try {
    const v = globalThis.localStorage?.getItem(MODE_KEY);
    return v && (CHAT_MODES as readonly string[]).includes(v) ? (v as ChatMode) : "default";
  } catch {
    return "default";
  }
}
const mode = ref<ChatMode>(savedMode());
watch(mode, (v) => {
  try {
    globalThis.localStorage?.setItem(MODE_KEY, v);
  } catch {
    // storage blocked: the mode lasts for this view only
  }
});

provideChatImages((id) => s.images[id]);

// ---- running shells (card m-mwxfy59gbblk): Ctrl+B moves the running foreground calls to the background ---------
provideChatBackground((id) => chat.backgroundTask(id));
function onShellKey(e: KeyboardEvent): void {
  // Only while a shell runs, so Ctrl+B keeps its usual meaning otherwise.
  if (!e.ctrlKey || e.altKey || e.shiftKey || e.metaKey || e.key.toLowerCase() !== "b") return;
  if (Object.keys(s.shells).length === 0) return;
  e.preventDefault();
  e.stopPropagation();
  void chat.backgroundTask();
}

// ---- subagents (card m-mwx8vrsqtpwh): the strip and one subagent's transcript in place of the chat ------------
// Agent HQ's live session rows give the original its subagent list; this page has none, so the strip stays empty.
const subagents = computed((): Subagent[] => []);
const openSubId = ref<string | null>(null);
const openSub = computed(() => subagents.value.find((x) => x.agentId === openSubId.value) ?? null);
/** The parent's call that started the open subagent, when it is on the loaded transcript pages. */
const openSubCall = computed(() =>
  entries.value.find(
    (e): e is TranscriptSubagentEntry => e.kind === "subagent" && e.agentId === openSubId.value,
  ),
);
// A new chat or another session closes the subagent view.
watch(
  () => s.sessionId,
  () => (openSubId.value = null),
);

const pages = useTranscriptPages(m.client, {
  sessionId: () => s.sessionId ?? "",
  enabled: () => s.sessionId !== null,
  poke: () => s.transcriptTick,
});

/**
 * The transcript of this chat's session. The pages keep their last session's entries while disabled, so a new chat
 * (no session id until `init`) would show the old chat under its first message.
 */
const entries = computed(() => (s.sessionId ? pages.entries.value : []));

/** Finished replies the transcript has not caught up with yet (shown after the timeline until it does). */
const pendingReplies = computed(() =>
  unshownReplies(
    s.replies,
    // Slash command output comes live as a reply but sits in the transcript as a notice: both count as shown.
    entries.value.flatMap((e) =>
      (e.kind === "assistant" || e.kind === "notice") && !e.sidechain ? [e.text] : [],
    ),
  ),
);

const working = computed(() => s.state === "working");

// Prompts: the SDK asks the chat itself (`s.prompts`, ChatPromptPanel) and waits until answered or stopped.
// The Agent HQ hook panels of the original are not on this page.
const started = computed(() => s.state !== "none");
const blocked = computed(() => s.state === "logged-out" || s.state === "starting");

const live = computed(() => s.state === "idle" || s.state === "working" || s.state === "starting");

/** The desktop owns the chat: it is there once `attach` answered (the desktop starts its process on the first message). */
async function ensureChat(): Promise<boolean> {
  return !!s.chatId;
}

/**
 * Commands the panel answers itself, like Claude Code's panel: they never reach the CLI, so nothing lands in the
 * transcript or Claude's context. `true` when `text` was one.
 */
function panelCommand(text: string): boolean {
  const cmd = /^\/(\S+)\s*$/.exec(text.trim())?.[1]?.toLowerCase();
  switch (cmd) {
    case "usage":
    case "cost":
    case "stats":
      usageStrip.value?.show();
      return started.value || (pushToast(m.state, "info", "Usage shows after the chat starts."), true);
    case "model":
    case "effort":
      modelPicker.value?.show();
      return true;
    case "mcp":
      if (s.chatId && live.value) mcpPanel.value?.show();
      else pushToast(m.state, "info", "MCP servers show after the chat starts.");
      return true;
    case "clear":
    case "new":
      pushToast(m.state, "info", "Start a new chat from the panel list.");
      return true;
    default:
      return false;
  }
}
const usageStrip = ref<InstanceType<typeof ChatUsageStrip> | null>(null);
const modelPicker = ref<InstanceType<typeof ChatModelPicker> | null>(null);

// ---- /mcp (card m-mwxg5a4hv6jo): the chat's MCP servers; reconnect one after a rebuild without a terminal -------
const mcpPanel = ref<InstanceType<typeof ChatMcpPanel> | null>(null);
function liveChatId(): string {
  if (!s.chatId || !live.value) throw new Error("The chat is not running.");
  return s.chatId;
}
const mcp = {
  load: () => m.client.call("chatMcpStatus", liveChatId()),
};
async function send(text: string, images: ChatImage[]): Promise<void> {
  if (images.length === 0 && panelCommand(text)) return;
  if (!working.value && !(await ensureChat())) return;
  pinned = true; // your own message brings the chat back to the bottom
  const full = text;
  if (working.value) {
    queueMessage(text, full, images);
    return;
  }
  await chat.send(full, images);
}

// ---- messages queued while Claude works --------------------------------------------------------------------
// A queued message waits QUEUE_GRACE_MS here (Cancel puts it back in the box), then goes to the SDK, and Claude
// Code slips it in at Claude's next break between tool calls. The SDK takes a message the moment it is pushed, so
// the grace is the only time it can be cancelled. One still held when the turn ends goes at once.
const QUEUE_GRACE_MS = 3000;
const queue = ref<{ at: number; typed: string; full: string; images: ChatImage[] }[]>([]);
const queueTimers = new Map<number, ReturnType<typeof setTimeout>>();
const composer = ref<InstanceType<typeof ChatComposer> | null>(null);
function queueMessage(typed: string, full: string, images: ChatImage[]): void {
  let at = Date.now();
  while (queue.value.some((q) => q.at === at)) at++;
  queue.value.push({ at, typed, full, images });
  s.local.push({ at, text: typed || "(image)", queued: true });
  queueTimers.set(
    at,
    setTimeout(() => deliverQueued(at), QUEUE_GRACE_MS),
  );
}
function deliverQueued(at: number): void {
  const q = queue.value.find((x) => x.at === at);
  if (!q) return;
  dropQueued(at);
  void chat.send(q.full, q.images);
}
function dropQueued(at: number): void {
  clearTimeout(queueTimers.get(at));
  queueTimers.delete(at);
  queue.value = queue.value.filter((q) => q.at !== at);
  const i = s.local.findIndex((l) => l.queued && l.at === at);
  if (i >= 0) s.local.splice(i, 1);
}
onBeforeUnmount(() => {
  for (const t of queueTimers.values()) clearTimeout(t);
});
function cancelQueued(at: number): void {
  const q = queue.value.find((x) => x.at === at);
  if (!q) return;
  dropQueued(at);
  composer.value?.restore(q.typed);
}
watch(
  () => s.state,
  (state) => {
    if (state !== "idle" || queue.value.length === 0) return;
    const items = queue.value;
    for (const q of items) dropQueued(q.at);
    void chat.send(
      items
        .map((q) => q.full)
        .filter(Boolean)
        .join("\n\n"),
      items.flatMap((q) => q.images),
    );
  },
);
// A new chat or another session drops what was queued for the old one.
watch(
  () => s.chatId,
  () => {
    for (const t of queueTimers.values()) clearTimeout(t);
    queueTimers.clear();
    queue.value = [];
  },
);

// ---- composer extras: / commands and @ files ----------------------------------------------------------------
async function listCommands(): Promise<ChatCommand[]> {
  if (!(await ensureChat()) || !s.chatId) return [];
  return m.client.call("chatCommands", s.chatId);
}
function findFiles(query: string): Promise<string[]> {
  return m.client.call("chatFindFiles", s.cwd || props.panel.cwd, query);
}

// ---- session controls (card m-mwwxaoaf7jqd) -----------------------------------------------------------------
const composerMode = computed(() => (s.chatId && live.value ? s.mode : mode.value));
function setMode(v: ChatMode): void {
  mode.value = v;
  if (s.chatId && live.value) void chat.configure({ mode: v });
}
/**
 * Opening the picker shows the host's cached list and never starts a chat. A running chat refreshes the list in the
 * background; with no cache and no chat (first use) the chat starts to ask Claude.
 */
async function openPicker(): Promise<void> {
  await chat.loadCachedModels();
  if (s.chatId && live.value) void chat.loadModels();
  else if (!s.models && (await ensureChat())) await chat.loadModels();
}
async function pickModel(change: { model?: string; effort?: ChatEffort }): Promise<void> {
  if (await ensureChat()) await chat.configure(change);
}

const barTitle = computed(
  () => clip(props.panel.title ?? s.local[0]?.text ?? "", 80) || folderName(s.cwd || props.panel.cwd) || "Chat",
);
function folderName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? "";
}
const barSub = computed(() => clip(s.cwd || props.panel.cwd, 120));
const bar = computed(() => sessionBar(s.state, s.prompts.length > 0, s.lastTurn?.at ?? null));

// ---- attach: the desktop owns the chat; this page subscribes and replays ---------------------------------------
function attach(): void {
  const p = props.panel;
  const ref = { id: p.id, chatId: p.chatId, cwd: p.cwd, ...(p.sessionId ? { sessionId: p.sessionId } : {}) };
  void chat.attach(ref).then(() => void chat.loadCachedModels());
}
onMounted(attach);
// A reconnect (a new `init`) starts the chat from an empty state again and reads the transcript anew.
watch(
  () => m.state.epoch,
  () => {
    attach();
    void pages.reload();
  },
);
// The desktop chat moved to another session (new chat, /clear, resume): follow it.
watch(
  () => props.panel.sessionId,
  (id) => {
    if (id && id !== s.sessionId) s.sessionId = id;
  },
);

/** The effort the picker shows: the one picked, else the one Claude Code ran the newest reply at. */
const shownEffort = computed((): ChatEffort | null => {
  if (s.effort) return s.effort;
  for (let i = entries.value.length - 1; i >= 0; i--) {
    const e = entries.value[i]!.effort;
    if (e && (CHAT_EFFORTS as readonly string[]).includes(e)) return e as ChatEffort;
  }
  return null;
});

// ---- status for the header and the list --------------------------------------------------------------------
const status = computed((): ChatStatus => ({
  sessionId: s.sessionId,
  title: barTitle.value,
  tone: s.prompts.length > 0 ? "warn" : working.value ? "now" : "idle",
  state: s.state === "none" ? "New" : bar.value.label,
  working: working.value,
  waiting: s.prompts.length > 0,
  empty: s.state === "none" && !s.sessionId,
}));
watch(status, (v) => emit("status", v), { immediate: true, deep: true });

// ---- cache warning: a changed model or effort re-sends the whole context ---------------------------------------
/** The model and effort the warm prompt cache was written with (the last turn). */
const cacheKey = ref<CacheKey | null>(null);
watch(
  () => s.lastTurn?.at,
  () => {
    if (s.lastTurn && s.model) cacheKey.value = { model: s.model, effort: s.effort };
  },
);
watch(
  () => s.chatId,
  () => {
    cacheKey.value = null;
  },
);
const cacheWarning = computed(() =>
  cacheChangeWarning(
    cacheKey.value,
    { model: s.model, effort: s.effort },
    s.models,
    s.context?.tokens ?? 0,
    // While Claude works the cache is being refreshed.
    !usage.value.cache?.expired,
  ),
);

// ---- usage strip: the chat's own windows ---------------------------------------------------------------------
const usage = computed(() => ({
  rows: usageRows(s.windows, m.state.snapshot?.limits.claude ?? undefined, now.value),
  context: contextRow(s.context),
  cache: cacheTimer(s.lastTurn?.at ?? null, s.cacheTtlMs, working.value, now.value),
  totals: sessionTotals(s.modelUsage, s.costUsd),
}));

const doneLine = computed(() => {
  const t = s.lastTurn;
  if (!t || working.value) return "";
  const parts = [`${t.ok ? "Done" : "Stopped"} ${hm(t.at)}`, shortSecs(t.durationMs)];
  if (t.tokens > 0) parts.push(`${formatTokens(t.tokens)} tokens`);
  return parts.join(" · ");
});

// Keep the newest content in view while the user is at the bottom.
const scroller = ref<HTMLElement | null>(null);
// Like the Agent HQ drawer: scrolling up unsticks at once, reaching the bottom sticks again. (Re-checking the 40 px
// zone on every scroll let streamed text pull a reader back down between two small wheel steps.)
let pinned = true;
let lastTop = 0;
function onScroll(): void {
  const el = scroller.value;
  if (!el) return;
  if (el.scrollTop < lastTop - 1) pinned = false;
  else if (el.scrollHeight - el.scrollTop - el.clientHeight < 40) pinned = true;
  lastTop = el.scrollTop;
  // Near the top: the next older page joins in front (like scrolling up in Claude Code's panel).
  if (el.scrollTop < 80 && !pinned) void loadOlder();
}

/** Earlier messages of a resumed (or long) chat: an older page in front, keeping what is on screen in place. */
const canLoadOlder = computed(
  () => !!s.sessionId && pages.state.value === "ready" && pages.cursor.value !== null,
);
async function loadOlder(): Promise<void> {
  const el = scroller.value;
  if (!el || !canLoadOlder.value || pages.loadingOlder.value) return;
  const fromBottom = el.scrollHeight - el.scrollTop;
  await pages.loadOlder();
  await nextTick();
  el.scrollTop = el.scrollHeight - fromBottom;
  lastTop = el.scrollTop;
}
watch(
  () => [entries.value.length, s.streaming?.text.length ?? 0, s.local.length, s.activity] as const,
  () =>
    void nextTick(() => {
      const el = scroller.value;
      if (el && pinned) {
        el.scrollTop = el.scrollHeight;
        lastTop = el.scrollTop;
      }
    }),
);
</script>

<template>
  <section class="chat" aria-label="Chat with Claude" @keydown="onShellKey">
    <header class="bar">
      <button type="button" class="back-btn" aria-label="Back to the chat list" @click="emit('back')">
        <svg viewBox="0 0 16 16" width="18" height="18" aria-hidden="true">
          <path d="M10 3 5 8l5 5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
        </svg>
      </button>
      <span :class="['dot', `dot--${bar.tone}`]" aria-hidden="true"></span>
      <span class="titles">
        <b class="t">{{ barTitle }}</b>
        <span class="sub">{{ barSub }}</span>
      </span>
      <span :class="['state', `state--${bar.tone}`]">{{ bar.label }}</span>
      <ChatSessionMenu :chat-id="panel.chatId" @closed="emit('back')" />
    </header>
    <ChatSubagentStrip
      :subagents="subagents"
      :open-id="openSub ? openSubId : null"
      @open="openSubId = $event"
    />
    <ChatShellStrip
      :shells="s.shells"
      :tasks="s.tasks"
      :now="now"
      @stop="chat.stopTask($event)"
      @background="chat.backgroundTask($event)"
    />
    <div ref="scroller" :class="['stream', { waiting: s.prompts.length > 0 }]" @scroll="onScroll">
      <div v-if="openSub && s.sessionId" class="sub-view">
        <button type="button" class="mw-btn mw-btn--quiet back" @click="openSubId = null">
          ← Back to the chat
        </button>
        <SubagentThread
          :sub="openSub"
          :session-id="s.sessionId"
          :open="true"
          :call="openSubCall"
          :parent="shortModelName(s.model) || 'Claude'"
          :now="now"
          :subagents="subagents"
          @update:open="!$event && (openSubId = null)"
          @open-sub="openSubId = $event"
        />
      </div>
      <div v-show="!(openSub && s.sessionId)" class="main">
        <button
          v-if="canLoadOlder"
          type="button"
          class="mw-btn mw-btn--quiet older"
          :disabled="pages.loadingOlder.value"
          @click="loadOlder"
        >
          {{ pages.loadingOlder.value ? "Loading…" : "Load earlier messages" }}
        </button>
        <p v-if="s.state === 'starting'" class="mw-note hello">Connecting to the chat on the desktop…</p>
        <ChatTimeline
          v-if="s.sessionId || s.local.length"
          :entries="entries"
          :session-id="s.sessionId ?? ''"
          :local="s.local"
          :running="working"
          :now="now"
          :subagents="subagents"
          you-label="You"
          cancel-queued
          @open-sub="openSubId = $event"
          @cancel-queued="cancelQueued"
        />
        <div v-for="r in pendingReplies" :key="r.messageId" class="live-reply">
          <MarkdownText class="md" :source="r.text" />
        </div>
        <div v-if="s.streaming?.text" class="live-reply" aria-live="off">
          <ChatLiveText :text="s.streaming.text"><span class="caret" aria-hidden="true"></span></ChatLiveText>
        </div>
        <div v-if="s.activity" :class="['prog', `prog--${s.mode}`]" role="status">
          <ChatModeIcon :mode="s.mode" />
          <span class="flow">{{ s.activity }}</span>
        </div>
        <div v-if="doneLine" class="done"><span class="ck" aria-hidden="true">✓</span>{{ doneLine }}</div>
        <p v-for="(e, i) in s.lastTurn?.errors ?? []" :key="i" class="mw-note err">{{ clip(e, 400) }}</p>

        <div v-if="s.state === 'logged-out'" class="notice mw-tint mw-tint--err" role="alert">
          <b>Claude Code is logged out on the desktop</b>
          <span class="mw-note">Log in on the desktop, then send a message here.</span>
        </div>
        <div v-else-if="s.state === 'error'" class="notice mw-tint mw-tint--err" role="alert">
          <b>The chat stopped</b>
          <span class="mw-note">{{ clip(s.message, 600) }}</span>
          <span class="mw-note">Send a message to start it again.</span>
        </div>
        <p v-else-if="s.message && s.state !== 'closed'" class="mw-note err" role="alert">
          {{ clip(s.message, 400) }}
        </p>
      </div>
    </div>
    <div v-if="s.prompts.length" class="asks" aria-label="Needs your answer">
      <ChatPromptPanel v-for="p in s.prompts" :key="p.id" :prompt="p" @answer="chat.answer(p.id, $event)" />
    </div>
    <div v-if="cacheWarning && !working" class="cache-warn" role="status">
      <span class="ico" aria-hidden="true">⚠</span><span class="msg">{{ cacheWarning.text }}</span>
      <button type="button" class="mw-btn mw-btn--quiet" @click="pickModel(cacheWarning.back)">
        Switch back
      </button>
    </div>
    <ChatMcpPanel ref="mcpPanel" v-bind="mcp" />
    <ChatComposer
      ref="composer"
      :mode="composerMode"
      :auto-allowed="currentModel(s.models, s.model)?.autoMode"
      :working="working"
      :disabled="blocked"
      :commands="listCommands"
      :find-files="findFiles"
      :context="null"
      @update:mode="setMode"
      @send="send"
      @stop="chat.interrupt()"
    >
      <template #picker>
        <ChatModelPicker
          ref="modelPicker"
          :started="!!s.sessionId"
          :models="s.models"
          :model="s.model"
          :effort="shownEffort"
          :default-effort="s.defaultEffort"
          :rows="usage.rows"
          :disabled="s.state === 'logged-out'"
          @open="openPicker"
          @pick="pickModel"
        />
      </template>
      <template #extras>
        <ChatPlansMenu :chat-id="panel.chatId" :disabled="blocked" @pick="composer?.restore($event)" />
      </template>
    </ChatComposer>
    <ChatUsageStrip v-if="started && s.state !== 'logged-out'" ref="usageStrip" v-bind="usage" />
  </section>
</template>

<style scoped>
.chat {
  display: flex;
  flex-direction: column;
  min-height: 0;
  height: 100%;
}
/* The page's own header (the original has the session bar here). */
.bar {
  flex: none;
  display: flex;
  align-items: center;
  gap: 8px;
  min-height: 52px;
  padding: 4px 10px 4px 4px;
  padding-top: max(4px, env(safe-area-inset-top));
  border-bottom: 1px solid var(--mw-border);
  background: var(--mw-panel);
}
.back-btn {
  flex: none;
  display: grid;
  place-items: center;
  width: 44px;
  height: 44px;
  padding: 0;
  color: var(--mw-fg-emph);
  background: none;
  border: 0;
  border-radius: 10px;
  cursor: pointer;
}
.back-btn:active {
  background: var(--mw-hover, var(--mw-panel2));
}
.titles {
  flex: 1;
  min-width: 0;
  display: grid;
}
.t,
.sub {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.t {
  color: var(--mw-fg-emph);
}
.sub {
  font-size: 11px;
  color: var(--mw-muted);
}
.dot {
  flex: none;
  width: 9px;
  height: 9px;
  border-radius: 50%;
  background: var(--mw-muted);
}
.dot--now {
  background: var(--mw-now);
}
.dot--warn {
  background: var(--mw-warn);
}
.dot--ok {
  background: var(--mw-ok);
}
.dot--err {
  background: var(--mw-error);
}
.state {
  flex: none;
  font-size: 11.5px;
  color: var(--mw-muted);
}
.state--warn {
  color: var(--mw-warn);
  font-weight: 600;
}
.state--now {
  color: var(--mw-now);
}
.state--err {
  color: var(--mw-error);
}
.stream {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 10px 12px;
}
.hello {
  margin: 8px 0;
}
/* A waiting prompt dims the chat behind it (mockup v9); hovering the chat brings it back for a re-read. */
.stream {
  transition:
    opacity 0.3s,
    filter 0.3s;
}
.stream.waiting {
  opacity: 0.5;
  filter: saturate(0.6);
}
.stream.waiting:hover {
  opacity: 1;
  filter: none;
}
/* No hover on a phone: the dimmed chat would stay dim, so a touch screen keeps it readable. */
@media (hover: none) {
  .stream.waiting {
    opacity: 1;
    filter: none;
  }
}
/* Prompts sit raised above the composer (mockup v8): a lift shadow over the chat. */
/* A column whose prompts keep their full height, so .asks scrolls. In a grid a squeezed .asks shrank the prompts
   to their minimum, which counts a scroll box (the delete list, the plan text) as 0 px tall, and cut them off. */
.asks {
  display: flex;
  flex-direction: column;
  gap: 8px;
  max-height: 55dvh;
  padding: 8px 10px 0;
  overflow-y: auto;
  box-shadow: var(--mw-shadow);
}
.asks > * {
  flex-shrink: 0;
}
/* Each prompt kind keeps its fixed semantic colour (mockup v8): permission amber, question blue, plan green. */
.asks .ask-perm {
  --k: var(--mw-warn);
}
.asks .ask-q {
  --k: var(--mw-now);
}
.asks .ask-plan {
  --k: var(--mw-ok);
}
.asks .docked {
  border: 1.5px solid var(--k);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--k) 14%, transparent);
}
.mono {
  font-family: var(--mw-font-mono);
}
/* The chat's rows stay laid out by .stream (v-show hides them while a subagent is open, keeping their state). */
.main {
  display: contents;
}
.sub-view {
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-width: 0;
}
.back,
.older {
  align-self: center;
}
.back {
  align-self: flex-start;
}
/* Sits where the timeline's reply will (ChatTimeline .turn: 38px time column + 8px gap; .reply type and spacing),
   so the text does not jump when the transcript takes over. */
.live-reply {
  min-width: 0;
  margin: 4px 0;
  padding: 2px 2px 2px 46px;
  font-size: 13px;
  line-height: 1.5;
  color: var(--mw-fg);
  overflow-wrap: anywhere;
}
.caret {
  display: inline-block;
  width: 7px;
  height: 13px;
  margin-left: 2px;
  vertical-align: -2px;
  background: var(--mw-accent);
  animation: blink 1s steps(2) infinite;
}
@keyframes blink {
  50% {
    opacity: 0;
  }
}
/* Progress (mockup v4): a slowly twinkling sparkle and a grey shimmer flowing left to right over the phrase. */
.prog {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 12px;
}
.prog svg {
  flex: none;
  width: 13px;
  height: 13px;
  color: var(--mw-fg-emph);
  animation: twinkle 1.8s ease-in-out infinite;
}
@keyframes twinkle {
  0%,
  100% {
    opacity: 1;
    transform: scale(1);
  }
  50% {
    opacity: 0.25;
    transform: scale(0.82);
  }
}
/* Mode colours (fixed per theme): Auto edit the "now" blue, Plan purple; Auto flows through the rainbow. */
.prog--acceptEdits {
  --k: var(--mw-now);
}
.prog--plan {
  --k: var(--mw-model-opus);
}
.prog--acceptEdits svg,
.prog--plan svg {
  color: var(--k);
}
.prog--acceptEdits .flow,
.prog--plan .flow {
  background-image: linear-gradient(
    90deg,
    color-mix(in srgb, var(--k) 55%, var(--mw-muted)) 30%,
    var(--k) 50%,
    color-mix(in srgb, var(--k) 55%, var(--mw-muted)) 70%
  );
}
.prog--auto svg {
  animation:
    twinkle 1.8s ease-in-out infinite,
    rainbow 4s linear infinite;
}
.prog--auto .flow {
  background-image: linear-gradient(90deg, var(--mw-rb));
  background-size: 200% 100%;
  animation-name: flow-rb;
}
/* One 200% tile per loop: position p shifts the image by (1 - 2) × p, so 0 → -200% moves it one tile right. */
@keyframes flow-rb {
  from {
    background-position: 0% 0;
  }
  to {
    background-position: -200% 0;
  }
}
@keyframes rainbow {
  0%,
  100% {
    color: var(--mw-c1);
  }
  20% {
    color: var(--mw-c2);
  }
  40% {
    color: var(--mw-c3);
  }
  60% {
    color: var(--mw-c4);
  }
  80% {
    color: var(--mw-c5);
  }
}
.flow {
  font-weight: 600;
  color: transparent;
  background: linear-gradient(90deg, var(--mw-muted) 30%, var(--mw-fg-emph) 50%, var(--mw-muted) 70%);
  background-size: 250% 100%;
  -webkit-background-clip: text;
  background-clip: text;
  animation: flow 2.4s linear infinite;
}
/*
 * A seamless loop moves the repeating gradient exactly one tile (250% of the text's width). Position p shifts the
 * image by (1 - 2.5) × p of the width, so 0% → -166.667% is one tile to the right; the old 100% → -150% moved
 * 1.5 tiles and jumped back mid-way.
 */
@keyframes flow {
  from {
    background-position: 0% 0;
  }
  to {
    background-position: -166.667% 0;
  }
}
.done {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 11px;
  color: var(--mw-muted);
}
.ck {
  font-weight: 700;
  color: var(--mw-ok);
}
/* Raised just above the composer, like the prompts: the next message would re-send the context. */
.cache-warn {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 6px 10px 0;
  padding: 6px 10px;
  font-size: 11.5px;
  border-radius: 8px;
}
/* Fixed warn colour: a full border and a top tint (no left stripe). */
.cache-warn {
  color: var(--mw-fg);
  background: linear-gradient(
    180deg,
    color-mix(in srgb, var(--mw-warn) 18%, var(--mw-panel2)),
    color-mix(in srgb, var(--mw-warn) 6%, var(--mw-panel2))
  );
  border: 1px solid color-mix(in srgb, var(--mw-warn) 60%, transparent);
}
.cache-warn .ico {
  flex: none;
  color: var(--mw-warn);
  font-weight: 700;
}
.cache-warn .msg {
  flex: 1;
  min-width: 0;
}
.cache-warn .mw-btn {
  flex: none;
  padding: 2px 10px;
  font-size: 11.5px;
}
.notice {
  display: grid;
  gap: 6px;
  padding: 10px 12px;
  border-radius: 8px;
}
.notice code {
  padding: 0 3px;
  font: 12px var(--mw-font-mono);
  background: var(--mw-code-bg);
  border-radius: 3px;
}
.steps {
  margin: 0;
  padding-left: 18px;
  display: grid;
  gap: 3px;
  font-size: 12px;
}
.btns {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}
.err {
  color: var(--mw-error);
}
@media (prefers-reduced-motion: reduce) {
  .caret,
  .prog svg,
  .flow {
    animation: none;
  }
  .flow {
    color: var(--mw-fg);
    background: none;
  }
  /* Still: the phrase keeps its mode colour as plain text. */
  .prog .flow {
    color: var(--k, var(--mw-fg));
    background: none;
  }
  .prog--auto .flow,
  .prog--auto svg {
    color: var(--mw-c3);
  }
}
</style>
