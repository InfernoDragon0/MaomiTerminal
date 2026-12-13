<script setup lang="ts">
/**
 * One subagent of the session drawer's Subagents tab (mockup `agent-hq-chat-timeline` v6/v7): a bordered fold
 * row (label, model, phase / activity, time, tokens, status); opened, it loads the subagent's own transcript
 * page (only then) and renders it with the same {@link ChatTimeline} pieces: the task bubble from the parent
 * (left, model-coloured border), thought, tool calls, replies, then "Returned to <parent>" once it is done (the
 * call's result, or the subagent's last reply when the result is only an async launch notice).
 * `flash` changing (a Chat link row was clicked) scrolls the row into view and flashes its header once.
 */
import { formatElapsed, formatTokens, type Subagent, type TranscriptSubagentEntry } from "@maomi/core";
import { computed, nextTick, ref, watch } from "vue";
import { modelHue, returnedText } from "../chatTimeline.js";
import { useMaomi } from "../composables.js";
import { useTranscriptPages } from "../transcriptPages.js";
import { clip } from "../view.js";
import ChatFold from "./ChatFold.vue";
import ChatTimeline from "./ChatTimeline.vue";
import ModelBadge from "./ModelBadge.vue";

const props = withDefaults(
  defineProps<{
    sub: Subagent;
    sessionId: string;
    open: boolean;
    /** The parent's call that started it (from the main timeline), when loaded. */
    call?: TranscriptSubagentEntry;
    /** The parent's name ("opus"). */
    parent: string;
    now: number;
    subagents?: Subagent[];
    /** Prompts of this subagent waiting in the dock. */
    asks?: number;
    /** Bumped to scroll to and flash this thread. */
    flash?: number;
  }>(),
  { call: undefined, subagents: () => [], asks: 0, flash: 0 },
);
const emit = defineEmits<{ "update:open": [open: boolean]; openSub: [agentId: string] }>();

const { client } = useMaomi();
const running = computed(() => props.sub.status !== "done");
const pages = useTranscriptPages(client, {
  sessionId: () => props.sessionId,
  agentId: () => props.sub.agentId,
  enabled: () => props.open,
  poke: () => `${props.sub.status}|${props.sub.tokens}|${props.sub.activity ?? ""}`,
});
const { entries, state, error, cursor, loadingOlder } = pages;

const label = computed(() => props.sub.description || props.sub.agentType || "Subagent");
const shortLabel = computed(() => props.sub.agentType || clip(label.value, 40));
const meta = computed(() => {
  const s = props.sub;
  const parts: string[] = [];
  if (s.phase) parts.push(clip(s.phase, 40));
  if (running.value && s.activity) parts.push(clip(s.activity, 80));
  parts.push(formatElapsed(s.elapsedMs), `${formatTokens(s.tokens)} tokens`);
  return parts.join(" · ");
});
/** The prompt is not on the loaded pages yet: show the parent's copy of it on top. */
const parentTask = computed(() =>
  props.call && (cursor.value !== null || !entries.value.some((e) => e.kind === "user"))
    ? props.call
    : undefined,
);
const returned = computed(() => (running.value ? "" : returnedText(props.call, entries.value)));
const retOpen = ref(false);

const root = ref<HTMLElement | null>(null);
const flashing = ref(false);
watch(
  () => props.flash,
  async (n) => {
    if (!n) return;
    await nextTick();
    const reduce = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    root.value?.scrollIntoView({ block: "start", behavior: reduce ? "auto" : "smooth" });
    flashing.value = false;
    await nextTick();
    flashing.value = true;
    setTimeout(() => (flashing.value = false), 1000);
  },
  { immediate: true },
);
</script>

<template>
  <div ref="root" :class="['thread', { flashing }]" :style="{ '--mc': modelHue(sub.model) }">
    <ChatFold variant="sub" :open="open" @update:open="emit('update:open', $event)">
      <template #head>
        <span class="t-name mw-ellipsis" :title="clip(label, 300)"
          ><b>Subagent</b> · {{ clip(label, 120) }}</span
        >
        <ModelBadge v-if="sub.model" class="t-model" :model="sub.model" />
        <span class="t-meta mw-num mw-ellipsis" :title="meta">{{ meta }}</span>
        <span v-if="asks" class="mw-badge" title="Waiting for your answer below">needs you</span>
        <span v-if="running" class="mw-chip mw-chip--now pulse"><span class="dot"></span>running</span>
        <span v-else class="mw-chip mw-chip--ok"><span class="dot"></span>done</span>
      </template>

      <template v-if="parentTask">
        <div class="who">Task from {{ parent }}</div>
        <div class="bubble task">
          <p class="txt">{{ parentTask.prompt }}</p>
        </div>
      </template>
      <button
        v-if="state === 'ready' && cursor !== null"
        type="button"
        class="mw-btn older"
        :disabled="loadingOlder"
        @click="pages.loadOlder()"
      >
        {{ loadingOlder ? "Loading…" : "Load earlier" }}
      </button>
      <p v-if="state === 'loading'" class="mw-note">Loading…</p>
      <p v-else-if="state === 'missing'" class="mw-note">No transcript was found for this subagent.</p>
      <p v-else-if="state === 'error'" class="mw-error-text">{{ clip(error, 300) }}</p>
      <p v-else-if="state === 'ready' && !entries.length" class="mw-note">Nothing written yet.</p>
      <ChatTimeline
        v-if="entries.length"
        :entries="entries"
        :session-id="sessionId"
        :agent-id="sub.agentId"
        :thread="{ label: shortLabel, model: sub.model, parent }"
        :running="running"
        :now="now"
        :subagents="subagents"
        @open-sub="emit('openSub', $event)"
      />
      <ChatFold v-if="returned" variant="ret" :open="retOpen" @update:open="retOpen = $event">
        <template #head>Returned to {{ parent }}</template>
        <p class="txt">{{ returned }}</p>
      </ChatFold>
    </ChatFold>
  </div>
</template>

<style scoped>
.thread {
  min-width: 0;
  border-radius: var(--mw-radius-ctl);
}
.thread.flashing {
  animation: th-flash 0.9s ease-out;
}
@keyframes th-flash {
  from {
    background: var(--mw-accent-soft);
  }
}
.t-name {
  flex: 0 1 auto;
  min-width: 0;
  font-size: 12px;
}
.t-name b {
  color: var(--mw-fg-emph);
}
.t-model {
  flex: 0 1 auto;
  min-width: 28px;
}
.t-meta {
  flex: 1 1 auto;
  min-width: 0;
  font-size: 11.5px;
  color: var(--mw-muted);
  text-align: right;
}
.pulse .dot {
  animation: th-pulse 1.4s infinite;
}
@keyframes th-pulse {
  50% {
    opacity: 0.35;
  }
}
.who {
  margin: 8px 0 3px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.4px;
  text-transform: uppercase;
  color: var(--mw-muted);
}
.bubble.task {
  padding: 9px 12px;
  color: var(--mw-fg-emph);
  --st: var(--mc);
  background: linear-gradient(180deg, color-mix(in srgb, var(--st) 12%, var(--mw-panel2)), var(--mw-panel2) 75%);
  border: 1px solid color-mix(in srgb, var(--st) 50%, var(--mw-border));
  border-radius: 12px;
}
.txt {
  margin: 0;
  font-size: 13px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  user-select: text;
}
.older {
  align-self: flex-start;
  margin: 6px 0 2px;
}
.mw-note,
.mw-error-text {
  margin: 6px 0;
}
@media (prefers-reduced-motion: reduce) {
  .thread.flashing,
  .pulse .dot {
    animation: none;
  }
}
</style>
