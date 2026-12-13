<script setup lang="ts">
/**
 * The Agent HQ chat timeline (D105; mockup `.maomi/mockups/pages/agent-hq-chat-timeline` v8): transcript
 * entries in time order, built into rows by {@link buildTimeline}.
 * - main thread: a time column per turn and "12 min later" dividers; every "you" message (terminal prompt,
 *   drawer-sent, queued) in one accent bubble on the right; images as metadata chips only (no image fetch);
 * - thinking folds ("Thought · 12s"; a block with no saved text is a greyed, non-clickable "Thought (empty)"),
 *   replies as Markdown, tool calls as {@link ChatToolRow}s (2+ in a row fold into "Used N tools", open while
 *   one runs or one is open), the AskUserQuestion card with the picked option, compactions as a dashed fold;
 * - a subagent call is one slim link row: `openSub` switches to the Subagents tab and opens that thread;
 * - `thread` (a subagent in the Subagents tab, the same pieces): no time column and no dividers; times sit in
 *   the who-labels and its prompt is the task bubble on the left with the model-coloured border.
 * Cut texts (long prompts, replies, thinking, summaries) load in full on request. New rows rise in.
 * Privacy (D105): entries and loaded blocks live in this component only; never stored or logged.
 */
import {
  formatElapsed,
  formatTokens,
  modelDisplayName,
  shortModelName,
  type Subagent,
  type TranscriptEntry,
  type TranscriptRef,
} from "@maomi/core";
import { computed, reactive, watch, type FunctionalComponent } from "vue";
import {
  buildTimeline,
  formatBytes,
  hm,
  isPicked,
  liveToolIds,
  modelHue,
  toolNames,
  turnBlocks,
  workSummary,
  type LocalMessage,
  type TimelineRow,
  type TurnBlock,
  type TurnItem,
} from "../chatTimeline.js";
import { useMaomi } from "../composables.js";
import { provideBlockLoader } from "../transcriptPages.js";
import { clip } from "../view.js";
import ChatFold from "./ChatFold.vue";
import ChatToolRow from "./ChatToolRow.vue";
import ChatYouShots from "./ChatYouShots.vue";
import { useBoardRefs } from "../chatBoard.js";
import { useChatImages } from "../chatSession.js";
import MarkdownText from "./MarkdownText.vue";

const props = withDefaults(
  defineProps<{
    entries: TranscriptEntry[];
    sessionId: string;
    /** A subagent's own timeline. */
    agentId?: string;
    /** Subagent thread mode: its label, model and the parent's name (for "Task from …"). */
    thread?: { label: string; model?: string; parent: string };
    local?: LocalMessage[];
    /** The session (or subagent) runs: trailing pending calls are live. */
    running?: boolean;
    now: number;
    /** The session's subagents, for the link rows. */
    subagents?: Subagent[];
    /** "You in terminal" / "You in chat panel". */
    youLabel?: string;
    /** Inside an Agent HQ card: no gap / day dividers, a narrower time column, smaller text. */
    compact?: boolean;
    /** Queued messages get a Cancel button (`cancelQueued` with the message's `at`). */
    cancelQueued?: boolean;
  }>(),
  {
    agentId: undefined,
    thread: undefined,
    local: () => [],
    running: false,
    subagents: () => [],
    youLabel: "You in terminal",
    compact: false,
    cancelQueued: false,
  },
);
const emit = defineEmits<{ openSub: [agentId: string]; cancelQueued: [at: number] }>();

const { client } = useMaomi();
/** In the chat panel your attached images show as pictures; Agent HQ keeps their size chips. */
const inChat = useChatImages() !== null;

// One card block per card per turn (from one prompt to the next): each reply gets the cards earlier replies of the
// turn already showed, so its later mentions stay chips.
const boardRefs = useBoardRefs();
const seenCards = computed(() => {
  const out = new Map<string, string[]>();
  const matcher = boardRefs?.matcher();
  if (!matcher) return out;
  let seen: string[] = [];
  for (const row of rows.value) {
    if (row.kind === "you") seen = [];
    if (row.kind !== "turn") continue;
    for (const it of row.items) {
      if (it.kind !== "reply") continue;
      out.set(it.key, seen);
      const ids = matcher
        .split(it.entry.text)
        .flatMap((s) => (typeof s !== "string" && s.ref.kind === "card" ? [s.ref.cardId] : []));
      if (ids.length) seen = [...new Set([...seen, ...ids])];
    }
  }
  return out;
});
const load = provideBlockLoader(
  client,
  () => props.sessionId,
  () => props.agentId,
);

const rows = computed((): TimelineRow[] =>
  buildTimeline(props.entries, {
    local: props.local,
    gaps: !props.thread && !props.compact,
    now: Date.now(),
  }),
);
const live = computed(() => liveToolIds(props.entries, props.running));

// ---- folds: open state by row key (survives refreshes; a lone call turning into a group keeps its own) ----
const folds = reactive(new Map<string, boolean>());
function isOpen(key: string, fallback = false): boolean {
  return folds.get(key) ?? fallback;
}
function setOpen(key: string, open: boolean): void {
  folds.set(key, open);
}
function groupOf(item: Extract<TurnItem, { kind: "tools" }>) {
  const running = item.tools.some((t) => live.value.has(t.id));
  return {
    running,
    failed: item.tools.filter((t) => t.status === "error").length,
    open: isOpen(item.key, running || item.tools.some((t) => isOpen(t.key))),
  };
}
// Work folds (each run of 2+ thoughts / calls in a turn): closed by default, even while running.
const blocks = computed(() => {
  const out = new Map<string, TurnBlock[]>();
  for (const row of rows.value) if (row.kind === "turn") out.set(row.key, turnBlocks(row.items));
  return out;
});
function blocksOf(row: Extract<TimelineRow, { kind: "turn" }>): TurnBlock[] {
  return blocks.value.get(row.key) ?? turnBlocks(row.items);
}
function workOf(b: TurnBlock) {
  const tools = b.kind === "work" ? b.tools : [];
  return {
    running: tools.some((t) => live.value.has(t.id)),
    failed: tools.filter((t) => t.status === "error").length,
  };
}
/** A lone item's wrapper: renders its slot as is (no element, no attributes). */
const Pass: FunctionalComponent = (_props, { slots }) => slots.default?.();
Pass.inheritAttrs = false;

// A group that starts running opens and stays open after it finishes (until the user closes it).
watch(live, (ids) => {
  for (const row of rows.value) {
    if (row.kind !== "turn") continue;
    for (const it of row.items) {
      if (it.kind === "tools" && !folds.has(it.key) && it.tools.some((t) => ids.has(t.id)))
        folds.set(it.key, true);
    }
  }
});

// ---- cut texts in full, on request ---------------------------------------------------------------------------
const full = reactive(new Map<string, string>());
const fullBusy = reactive(new Set<string>());
const fullError = reactive(new Map<string, string>());
async function showFull(key: string, refs: TranscriptRef[] | undefined): Promise<void> {
  if (!refs?.length || fullBusy.has(key)) return;
  fullBusy.add(key);
  fullError.delete(key);
  try {
    const blocks = await Promise.all(refs.map((r) => load(r)));
    const bad = blocks.find((b) => !b.ok);
    if (bad && !bad.ok) fullError.set(key, bad.error);
    else full.set(key, blocks.map((b) => (b.ok ? b.text : "")).join("\n\n"));
  } finally {
    fullBusy.delete(key);
  }
}

// ---- labels ---------------------------------------------------------------------------------------------------
function youNote(row: Extract<TimelineRow, { kind: "you" }>): string {
  if (row.via === "queued")
    return props.cancelQueued ? "queued · sends in a moment" : "queued · sends when the agent is ready";
  if (row.via === "maomi") return `You via Maomi · ${hm(row.at)}${row.entry ? "" : " · delivered"}`;
  return `${props.youLabel} · ${hm(row.at)}`;
}
function subOf(agentId: string | undefined): Subagent | undefined {
  return agentId ? props.subagents.find((s) => s.agentId === agentId) : undefined;
}
function subState(item: Extract<TurnItem, { kind: "subagent" }>): { text: string; cls: string } {
  const sub = subOf(item.entry.agentId);
  if (sub) return sub.status === "done" ? { text: "done", cls: "ok" } : { text: "running", cls: "now" };
  if (item.entry.status === "error") return { text: "failed", cls: "err" };
  return item.entry.status === "ok" ? { text: "done", cls: "ok" } : { text: "running", cls: "now" };
}
function subMeta(item: Extract<TurnItem, { kind: "subagent" }>): string {
  const sub = subOf(item.entry.agentId);
  const parts = [hm(item.entry.at)];
  if (sub) parts.push(formatElapsed(sub.elapsedMs), `${formatTokens(sub.tokens)} tokens`);
  return parts.join(" · ");
}
/** "Returned · 6s · 31.7k tokens · 2 tools" from the hand-back's totals. */
function handbackHead(e: Extract<TurnItem, { kind: "subagent" }>["entry"]): string {
  const parts = [e.status === "error" ? "Failed" : "Returned"];
  if (e.durationMs !== undefined) parts.push(formatElapsed(e.durationMs));
  if (e.tokens !== undefined) parts.push(`${formatTokens(e.tokens)} tokens`);
  if (e.toolUses !== undefined) parts.push(`${e.toolUses} ${e.toolUses === 1 ? "tool" : "tools"}`);
  return parts.join(" · ");
}
type NoticeEntry = Extract<TurnItem, { kind: "notice" }>["entry"];
const NOTICE_ICONS: Record<NoticeEntry["source"], string> = {
  command: "›",
  system: "ⓘ",
  hook: "⚓",
  interrupt: "⏹",
  task: "↩",
};
function noticeIcon(e: NoticeEntry): string {
  return e.level === "warning" || e.level === "error" ? "⚠" : NOTICE_ICONS[e.source];
}
const NOTICE_TITLES: Record<NoticeEntry["source"], string> = {
  command: "Slash command output",
  system: "Claude Code notice",
  hook: "Hook message",
  interrupt: "You stopped this turn",
  task: "A background task reported back",
};
function noticeTitle(e: NoticeEntry): string {
  return NOTICE_TITLES[e.source];
}
function subModel(item: Extract<TurnItem, { kind: "subagent" }>): string | undefined {
  return item.entry.model ?? subOf(item.entry.agentId)?.model;
}
function compactionHead(e: Extract<TimelineRow, { kind: "compaction" }>["entry"]): string {
  const bits = ["Context compacted"];
  if (e.trigger) bits.push(e.trigger);
  if (e.preTokens) bits.push(`${formatTokens(e.preTokens)} tokens before`);
  if (e.summary) bits.push("summary");
  return bits.join(" · ");
}
</script>

<template>
  <div
    :class="['tl', { thread: !!thread, compact }]"
    :style="thread ? { '--mc': modelHue(thread.model) } : undefined"
  >
    <template v-for="row in rows" :key="row.key">
      <div v-if="row.kind === 'gap'" class="gap rise">{{ row.label }}</div>

      <!-- a subagent's prompt: the task bubble from the parent -->
      <div v-else-if="row.kind === 'you' && thread" class="task-wrap rise">
        <div class="who">Task from {{ thread.parent }} · {{ hm(row.at) }}</div>
        <div class="bubble task">
          <p class="txt">{{ full.get(row.key) ?? row.text }}</p>
          <button
            v-if="row.entry?.truncated && !full.has(row.key)"
            type="button"
            class="mw-btn"
            :disabled="fullBusy.has(row.key)"
            @click="showFull(row.key, row.entry.ref ? [row.entry.ref] : undefined)"
          >
            Show the whole task
          </button>
        </div>
      </div>

      <div v-else-if="row.kind === 'you'" class="mine rise">
        <div :class="['bubble', { queued: row.via === 'queued' }]">
          <p class="txt">{{ full.get(row.key) ?? row.text }}</p>
          <button
            v-if="row.entry?.truncated && !full.has(row.key)"
            type="button"
            class="mw-btn more"
            :disabled="fullBusy.has(row.key)"
            @click="showFull(row.key, row.entry.ref ? [row.entry.ref] : undefined)"
          >
            Show the whole message
          </button>
          <ChatYouShots v-if="inChat && row.entry?.images?.length" :entry="row.entry" />
          <span
            v-for="(img, i) in inChat ? [] : (row.entry?.images ?? [])"
            :key="i"
            class="img-chip"
            title="Images are not loaded in the drawer; open the session's own window to see it"
            ><span aria-hidden="true">▦</span><b>{{ clip(img.mediaType, 40) }}</b> ·
            {{ formatBytes(img.bytes) }}</span
          >
        </div>
        <small v-if="row.via === 'queued'" class="q-note"
          ><span class="q-ico" aria-hidden="true">◷</span>{{ youNote(row) }}
          <button
            v-if="cancelQueued"
            type="button"
            class="q-cancel"
            title="Take it back into the message box"
            @click="emit('cancelQueued', row.at)"
          >
            Cancel
          </button></small
        >
        <small v-else>{{ youNote(row) }}</small>
        <small v-if="fullError.has(row.key)" class="mw-error-text">{{
          clip(fullError.get(row.key), 200)
        }}</small>
      </div>

      <ChatFold
        v-else-if="row.kind === 'compaction'"
        variant="compact"
        class="rise"
        :open="isOpen(row.key)"
        :disabled="!row.entry.summary"
        @update:open="setOpen(row.key, $event)"
      >
        <template #head>{{ compactionHead(row.entry) }}</template>
        <p class="pre">{{ full.get(row.key) ?? row.entry.summary }}</p>
        <button
          v-if="row.entry.truncated && !full.has(row.key)"
          type="button"
          class="mw-btn more"
          :disabled="fullBusy.has(row.key)"
          @click="showFull(row.key, row.entry.ref ? [row.entry.ref] : undefined)"
        >
          Show the whole summary
        </button>
      </ChatFold>

      <div v-else :class="['turn', 'rise', { bare: !!thread }]">
        <div v-if="!thread" class="ts mw-num" :title="new Date(row.at).toLocaleString()">
          {{ hm(row.at) }}
        </div>
        <div class="tc">
          <div v-if="thread" class="who">{{ thread.label }} · {{ hm(row.at) }}</div>
          <div
            v-else-if="row.model && !compact"
            class="turn-model"
            :title="`Written by ${row.model}${row.effort ? ` at ${row.effort} effort` : ''}`"
          >
            <span class="dot" :style="{ '--mc': modelHue(row.model) }" aria-hidden="true"></span
            >{{ modelDisplayName(row.model) }}<template v-if="row.effort"> · {{ row.effort }}</template>
          </div>
          <template v-for="b in blocksOf(row)" :key="b.key">
            <component
              :is="b.kind === 'work' ? ChatFold : Pass"
              v-bind="b.kind === 'work' ? { open: isOpen(b.key), variant: 'group work', live: false } : {}"
              @update:open="(open: boolean) => setOpen(b.key, open)"
            >
              <template v-if="b.kind === 'work'" #head>
                <b class="g-n">{{ workOf(b).running ? "Working" : "Worked" }}</b>
                <span class="g-names">{{ workSummary(b) }}</span>
                <span v-if="workOf(b).failed" class="mw-chip mw-chip--err"
                  ><span class="dot"></span>{{ workOf(b).failed }} failed</span
                >
                <span v-if="workOf(b).running" class="mw-chip mw-chip--now pulse"
                  ><span class="dot"></span>running</span
                >
              </template>
              <template v-for="it in b.items" :key="it.key">
                <div v-if="it.kind === 'thinking' && !it.entry.empty" class="thought">
                  <p class="pre">{{ full.get(it.key) ?? it.entry.text }}</p>
                  <button
                    v-if="it.entry.truncated && !full.has(it.key)"
                    type="button"
                    class="mw-btn more"
                    :disabled="fullBusy.has(it.key)"
                    @click="showFull(it.key, it.entry.ref ? [it.entry.ref] : undefined)"
                  >
                    Show all of it
                  </button>
                </div>
                <ChatFold
                  v-else-if="it.kind === 'thinking'"
                  variant="thinking"
                  :open="isOpen(it.key)"
                  :disabled="it.entry.empty"
                  :title="it.entry.empty ? 'The transcript kept no thinking text for this block' : undefined"
                  @update:open="setOpen(it.key, $event)"
                >
                  <template #head>{{
                    it.entry.empty ? "Thought (empty)" : `Thought${it.secs ? ` · ${it.secs}s` : ""}`
                  }}</template>
                  <p class="pre">{{ full.get(it.key) ?? it.entry.text }}</p>
                  <button
                    v-if="it.entry.truncated && !full.has(it.key)"
                    type="button"
                    class="mw-btn more"
                    :disabled="fullBusy.has(it.key)"
                    @click="showFull(it.key, it.entry.ref ? [it.entry.ref] : undefined)"
                  >
                    Show all of it
                  </button>
                </ChatFold>

                <div v-else-if="it.kind === 'reply'" class="reply">
                  <MarkdownText
                    class="md"
                    :source="full.get(it.key) ?? it.entry.text"
                    :seen-cards="seenCards.get(it.key) ?? []"
                  />
                  <button
                    v-if="it.entry.truncated && it.entry.refs?.length && !full.has(it.key)"
                    type="button"
                    class="mw-btn more"
                    :disabled="fullBusy.has(it.key)"
                    @click="showFull(it.key, it.entry.refs)"
                  >
                    Show the whole reply
                  </button>
                  <p v-if="fullError.has(it.key)" class="mw-error-text">
                    {{ clip(fullError.get(it.key), 200) }}
                  </p>
                </div>

                <template v-else-if="it.kind === 'tool'">
                  <ChatToolRow
                    :entry="it.entry"
                    :open="isOpen(it.key)"
                    :live="live.has(it.entry.id)"
                    :now="now"
                    @update:open="setOpen(it.key, $event)"
                  />
                </template>

                <template v-else-if="it.kind === 'tools'">
                  <ChatFold
                    variant="group"
                    :open="groupOf(it).open"
                    :live="false"
                    @update:open="setOpen(it.key, $event)"
                  >
                    <template #head>
                      <b class="g-n"
                        >{{ groupOf(it).running ? "Using" : "Used" }} {{ it.tools.length }} tools</b
                      >
                      <span class="g-names">{{ clip(toolNames(it.tools), 300) }}</span>
                      <span v-if="groupOf(it).failed" class="mw-chip mw-chip--err"
                        ><span class="dot"></span>{{ groupOf(it).failed }} failed</span
                      >
                      <span v-if="groupOf(it).running" class="mw-chip mw-chip--now pulse"
                        ><span class="dot"></span>running</span
                      >
                    </template>
                    <div class="rail">
                      <ChatToolRow
                        v-for="t in it.tools"
                        :key="t.key"
                        :entry="t"
                        :open="isOpen(t.key)"
                        :live="live.has(t.id)"
                        :now="now"
                        @update:open="setOpen(t.key, $event)"
                      />
                    </div>
                  </ChatFold>
                </template>

                <div v-else-if="it.kind === 'question'" class="ask">
                  <div class="ask-head">
                    <b>Question</b>
                    <span v-if="it.entry.status === 'ok'" class="mw-chip mw-chip--ok"
                      ><span class="dot"></span>answered</span
                    >
                    <span v-else-if="it.entry.status === 'error'" class="mw-chip mw-chip--err"
                      ><span class="dot"></span>not answered</span
                    >
                    <span v-else class="mw-chip mw-chip--now"><span class="dot"></span>waiting</span>
                  </div>
                  <template v-for="(q, qi) in it.entry.questions" :key="qi">
                    <p class="q">{{ q.question }}</p>
                    <div
                      v-for="o in q.options"
                      :key="o.label"
                      :class="['opt', { sel: isPicked(q.answer, o.label, q.multiSelect) }]"
                    >
                      <span class="radio" aria-hidden="true"></span>
                      <div>
                        <b>{{ o.label }}</b
                        ><span v-if="isPicked(q.answer, o.label, q.multiSelect)" class="mw-sr-only">
                          (picked)</span
                        >
                        <small v-if="o.description">{{ o.description }}</small>
                      </div>
                    </div>
                    <div
                      v-if="q.answer && !q.options.some((o) => isPicked(q.answer, o.label, q.multiSelect))"
                      class="note"
                    >
                      <b>Your answer</b>{{ q.answer }}
                    </div>
                    <div v-if="q.notes" class="note"><b>Your note</b>{{ q.notes }}</div>
                  </template>
                </div>

                <template v-else-if="it.kind === 'notice'">
                  <details
                    v-if="it.entry.text.includes('\n')"
                    :class="['notice', `notice--${it.entry.level ?? 'info'}`]"
                  >
                    <summary :title="noticeTitle(it.entry)">
                      <span class="n-ico" aria-hidden="true">{{ noticeIcon(it.entry) }}</span
                      >{{ clip(it.entry.text.split("\n")[0]!, 200) }}
                    </summary>
                    <p class="pre">{{ it.entry.text }}</p>
                  </details>
                  <p
                    v-else
                    :class="['notice', `notice--${it.entry.level ?? 'info'}`]"
                    :title="noticeTitle(it.entry)"
                  >
                    <span class="n-ico" aria-hidden="true">{{ noticeIcon(it.entry) }}</span
                    >{{ it.entry.text }}
                  </p>
                </template>

                <template v-else-if="it.kind === 'subagent'">
                  <button
                    type="button"
                    class="sublink"
                    :style="{ '--mc': modelHue(subModel(it)) }"
                    :disabled="!subOf(it.entry.agentId)"
                    :title="
                      subOf(it.entry.agentId)
                        ? 'Open this subagent in the Subagents tab'
                        : 'This subagent is no longer listed for the session'
                    "
                    @click="it.entry.agentId && emit('openSub', it.entry.agentId)"
                  >
                    <span class="sl-ico" aria-hidden="true">↳</span>
                    <span
                      class="sl-name"
                      :title="clip(it.entry.description || it.entry.agentType || 'task', 300)"
                      ><b>Subagent</b> ·
                      {{ clip(it.entry.description || it.entry.agentType || "task", 80) }}</span
                    >
                    <span v-if="subModel(it)" class="sl-model"
                      ><span class="dot"></span>{{ shortModelName(subModel(it)!) }}</span
                    >
                    <span class="sub-meta mw-num">{{ subMeta(it) }}</span>
                    <span :class="['sl-status', subState(it).cls]"
                      ><span class="dot"></span>{{ subState(it).text }}</span
                    >
                    <span v-if="subOf(it.entry.agentId)" class="sl-go">Open ›</span>
                  </button>
                  <details v-if="it.entry.result" class="notice handback">
                    <summary>
                      <span class="n-ico" aria-hidden="true">↩</span>{{ handbackHead(it.entry) }}
                    </summary>
                    <p class="pre">{{ full.get(`${it.key}:r`) ?? it.entry.result.preview }}</p>
                    <button
                      v-if="it.entry.result.truncated && !full.has(`${it.key}:r`)"
                      type="button"
                      class="mw-btn more"
                      :disabled="fullBusy.has(`${it.key}:r`)"
                      @click="showFull(`${it.key}:r`, [it.entry.result.ref])"
                    >
                      Show the whole report
                    </button>
                  </details>
                </template>
              </template>
            </component>
          </template>
          <div
            v-if="row.tokens && !(row.open && running)"
            class="turn-tokens mw-num"
            title="Output tokens Claude spent on this prompt (from the transcript)"
          >
            ↓ {{ formatTokens(row.tokens) }} tokens
          </div>
        </div>
      </div>
    </template>
  </div>
</template>

<style scoped>
.tl {
  --ind: 18px;
  display: flex;
  flex-direction: column;
  min-width: 0;
  font-size: 13px;
  line-height: 1.5;
}
/* Inside a card: tighter, smaller, a narrower time column. */
.tl.compact {
  font-size: 12px;
  line-height: 1.45;
}
.tl.compact .turn {
  grid-template-columns: 32px minmax(0, 1fr);
  gap: 6px;
  margin-top: 6px;
}
.gap {
  display: flex;
  align-items: center;
  gap: 10px;
  margin: 16px 0 4px;
  font-size: 11.5px;
  color: var(--mw-muted);
}
.gap:first-child {
  margin-top: 0;
}
.gap::before,
.gap::after {
  content: "";
  flex: 1;
  height: 1px;
  background: var(--mw-border-strong);
}
.turn {
  display: grid;
  grid-template-columns: 38px minmax(0, 1fr);
  gap: 8px;
  margin-top: 10px;
}
/* The cycle's output tokens, a small stamp under its last turn row. */
.turn-tokens {
  margin-top: 4px;
  font-size: 10.5px;
  color: var(--mw-muted);
}
.turn.bare {
  display: block;
}
.ts {
  padding-top: 4px;
  font-family: var(--mw-font-mono);
  font-size: 11px;
  color: var(--mw-muted);
  text-align: right;
}
.tc {
  display: flex;
  flex-direction: column;
  min-width: 0;
}
.who {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 8px 0 3px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.4px;
  text-transform: uppercase;
  color: var(--mw-muted);
}
.pre,
.txt {
  margin: 0;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  user-select: text;
}
.more {
  margin: 6px 0 2px;
}

/* Who wrote the turn ("Opus 5.5 · medium"), top right; the dot takes the model's fixed colour. */
.turn-model {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 5px;
  margin: 2px 0 -2px;
  font-size: 10.5px;
  color: var(--mw-muted);
}
.turn-model .dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--mc);
}

/* A thought with text: grey italics in the chat, like Claude Code's panel. */
.thought {
  min-width: 0;
  margin: 3px 0;
  font-size: 12.5px;
  font-style: italic;
  color: var(--mw-muted);
}
.thought > .more {
  font-style: normal;
}

/* Notices (command output, Claude Code and hook messages, stops, task reports) and subagent hand-backs: grey
   italic lines, like Claude Code's own panel. Multi-line ones open like a fold. */
.notice {
  min-width: 0;
  margin: 3px 0;
  font-size: 12px;
  font-style: italic;
  color: var(--mw-muted);
  overflow-wrap: anywhere;
}
/* --mw-warn itself: --mw-warn-fg is the text colour for on top of a warn fill, too dark on the panel. */
.notice--warning {
  color: var(--mw-warn);
}
.notice--error {
  color: var(--mw-error);
}
.notice summary {
  cursor: pointer;
  list-style: none;
}
.notice summary::-webkit-details-marker {
  display: none;
}
.notice summary:hover {
  color: var(--mw-fg);
}
.notice > .pre {
  margin: 4px 0 2px calc(var(--ind) - 4px);
  font-style: normal;
  color: var(--mw-fg);
  opacity: 0.85;
}
.n-ico {
  display: inline-block;
  width: 14px;
  margin-right: 4px;
  font-style: normal;
  text-align: center;
}
.handback {
  margin-top: 2px;
  padding-left: var(--ind);
}

/* every "you" message: one accent bubble on the right (queued: dashed, breathing) */
.mine {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 3px;
  margin-top: 10px;
}
.bubble {
  min-width: 0;
  padding: 9px 12px;
  color: var(--mw-fg-emph);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 12px;
}
.mine .bubble {
  max-width: 82%;
  background: var(--mw-accent-soft);
  border-color: var(--mw-accent);
}
/* Queued: the fixed "now" blue (not the theme accent), dashed while it waits for the turn to end. */
.mine .bubble.queued {
  color: var(--mw-fg);
  background: color-mix(in srgb, var(--mw-now) 8%, transparent);
  border-color: var(--mw-now);
  border-style: dashed;
  animation: tl-breathe 2.4s ease-in-out infinite;
}
.q-note {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}
.q-ico {
  color: var(--mw-now);
}
.q-cancel {
  padding: 0 6px;
  font: inherit;
  font-size: 11px;
  color: var(--mw-fg);
  background: none;
  border: 1px solid var(--mw-border-strong);
  border-radius: 5px;
  cursor: pointer;
}
.q-cancel:hover {
  background: var(--mw-hover);
}
.q-cancel:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: 1px;
}
@keyframes tl-breathe {
  50% {
    opacity: 0.6;
  }
}
.mine small {
  font-size: 11px;
  color: var(--mw-muted);
}
.img-chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  margin: 7px 6px 0 0;
  padding: 3px 10px;
  font-size: 11.5px;
  color: var(--mw-fg);
  background: var(--mw-panel);
  border: 1px dashed var(--mw-border-strong);
  border-radius: var(--mw-radius-ctl);
}
.img-chip b {
  font-weight: 600;
  color: var(--mw-fg-emph);
}
.task-wrap {
  margin-top: 4px;
}
/* The prompt sent to a subagent: a full border in the model colour + a backdrop tinted from the top. */
.bubble.task {
  --st: var(--mc, var(--mw-border-strong));
  background: linear-gradient(
    180deg,
    color-mix(in srgb, var(--st) 12%, var(--mw-panel2)),
    var(--mw-panel2) 75%
  );
  border-color: color-mix(in srgb, var(--st) 50%, var(--mw-border));
}

/* replies */
.reply {
  min-width: 0;
  padding: 2px 2px 2px 0;
  margin: 4px 0;
  color: var(--mw-fg);
  overflow-wrap: anywhere;
}

/* "Used N tools" */
.g-n {
  flex: none;
  font-weight: 600;
  color: var(--mw-fg);
}
.g-names {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  font: 11.5px var(--mw-font-mono);
  text-overflow: ellipsis;
  white-space: nowrap;
}
.rail {
  display: flex;
  flex-direction: column;
  gap: 1px;
}
.pulse .dot {
  animation: tl-pulse 1.4s infinite;
}
@keyframes tl-pulse {
  50% {
    opacity: 0.35;
  }
}

/* AskUserQuestion */
.ask {
  margin: 4px 0;
  padding: 11px 13px;
  background: var(--mw-panel);
  border: 1px solid var(--mw-border-strong);
  border-radius: var(--mw-radius-card-sm);
}
.ask-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12px;
  color: var(--mw-fg-emph);
}
.q {
  margin: 8px 0 6px;
  font-weight: 600;
  color: var(--mw-fg-emph);
}
.opt {
  display: flex;
  gap: 9px;
  margin-top: 5px;
  padding: 7px 10px;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border);
  border-radius: var(--mw-radius-card-sm);
}
.opt b {
  color: var(--mw-fg-emph);
}
.opt small {
  display: block;
  color: var(--mw-muted);
}
.radio {
  flex: none;
  width: 13px;
  height: 13px;
  margin-top: 3px;
  border: 2px solid var(--mw-muted);
  border-radius: 50%;
}
.opt.sel {
  background: var(--mw-accent-soft);
  border-color: var(--mw-accent);
}
.opt.sel .radio {
  background: radial-gradient(var(--mw-accent) 45%, transparent 50%);
  border-color: var(--mw-accent);
}
.note {
  margin-top: 8px;
  padding: 6px 10px;
  font-size: 12px;
  color: var(--mw-fg);
  white-space: pre-wrap;
  background: var(--mw-panel2);
  border: 1px solid color-mix(in srgb, var(--mw-accent) 45%, var(--mw-border));
  border-radius: var(--mw-radius-ctl);
}
.note b {
  display: block;
  font-size: 10.5px;
  letter-spacing: 0.5px;
  text-transform: uppercase;
  color: var(--mw-muted);
}

/* the subagent link row: one slim line, never wraps */
.sublink {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  max-width: 100%;
  min-width: 0;
  overflow: hidden;
  margin: 4px 0;
  padding: 4px 10px;
  font: inherit;
  font-size: 12px;
  color: var(--mw-fg);
  text-align: left;
  white-space: nowrap;
  cursor: pointer;
  background: var(--mw-panel);
  border: 1px solid var(--mw-border-strong);
  border-radius: var(--mw-radius-ctl);
  transition:
    border-color 0.15s,
    background 0.15s;
}
.sublink:hover:not(:disabled) {
  background: var(--mw-panel2);
  border-color: var(--mc);
}
.sublink:disabled {
  cursor: default;
}
.sublink:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: 1px;
}
.sublink b {
  color: var(--mw-fg-emph);
}
.sl-ico {
  flex: none;
  color: var(--mw-muted);
}
/* In a narrow view (the sidebar, a card) the name gives way first, with an ellipsis (full text in the title). */
.sl-name {
  flex: 0 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}
.sl-model,
.sl-status {
  display: inline-flex;
  flex: none;
  align-items: center;
  gap: 5px;
  font-size: 11.5px;
}
.sl-model {
  color: var(--mc);
}
.sl-model .dot,
.sl-status .dot {
  width: 6px;
  height: 6px;
  background: currentColor;
  border-radius: 50%;
}
.sl-status.ok {
  color: var(--mw-ok);
}
.sl-status.now {
  color: var(--mw-now);
}
.sl-status.err {
  color: var(--mw-error);
}
.sub-meta {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  font-size: 11.5px;
  color: var(--mw-muted);
  text-overflow: ellipsis;
}
.sl-go {
  flex: none;
  font-size: 11.5px;
  color: var(--mw-muted);
  transition:
    transform 0.15s,
    color 0.15s;
}
.sublink:hover .sl-go {
  color: var(--mw-fg-emph);
  transform: translateX(2px);
}

/* new rows rise in */
.rise {
  animation: tl-rise 0.38s cubic-bezier(0.2, 0.8, 0.2, 1) both;
}
@keyframes tl-rise {
  from {
    opacity: 0;
    transform: translateY(8px);
  }
}
@media (prefers-reduced-motion: reduce) {
  .rise,
  .mine .bubble.queued,
  .pulse .dot {
    animation: none;
  }
  .sublink,
  .sl-go {
    transition: none;
  }
}
</style>
