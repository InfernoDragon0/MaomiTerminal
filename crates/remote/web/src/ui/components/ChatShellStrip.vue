<script setup lang="ts">
/**
 * "N shells running" beside the chat's subagents strip (card m-mwxfy59gbblk). The dropdown lists the chat's running
 * foreground shell calls (each with Background, Ctrl+B) and its background tasks from the SDK (each with ✕ to stop
 * it). Only this panel's own chats have the data; terminal sessions do not show here.
 */
import { formatElapsed, type ChatTask } from "@maomi/core";
import { computed, onBeforeUnmount, ref, watch } from "vue";
import type { ChatShell } from "../chatSession.js";
import { clip } from "../view.js";

const props = defineProps<{ shells: Record<string, ChatShell>; tasks: ChatTask[]; now: number }>();
const emit = defineEmits<{ stop: [taskId: string]; background: [toolUseId: string] }>();

const fg = computed(() =>
  Object.entries(props.shells)
    .map(([id, s]) => ({ id, ...s }))
    .sort((a, b) => a.at - b.at),
);
const count = computed(() => fg.value.length + props.tasks.length);
const head = computed(() => `${count.value} ${count.value === 1 ? "shell" : "shells"} running`);
/** "monitor" for a Monitor task; shells (local_bash) need no word. */
const kindOf = (t: ChatTask) =>
  t.type && t.type !== "local_bash" ? t.type.replace(/^local_/, "").replace(/_/g, " ") : "";

const open = ref(false);
const root = ref<HTMLElement | null>(null);
/** Ids already sent, so a double click sends once; the next event list clears them. */
const pending = ref(new Set<string>());
watch(
  () => [props.tasks, props.shells],
  () => (pending.value = new Set()),
);
function stop(id: string): void {
  if (pending.value.has(id)) return;
  pending.value.add(id);
  emit("stop", id);
}
function toBackground(id: string): void {
  if (pending.value.has(id)) return;
  pending.value.add(id);
  emit("background", id);
}
watch(count, (n) => {
  if (n === 0) open.value = false;
});
function onDocDown(e: PointerEvent): void {
  if (root.value && !root.value.contains(e.target as Node)) open.value = false;
}
function onKey(e: KeyboardEvent): void {
  if (e.key === "Escape") open.value = false;
}
watch(open, (on) => {
  if (on) {
    document.addEventListener("pointerdown", onDocDown);
    document.addEventListener("keydown", onKey);
  } else {
    document.removeEventListener("pointerdown", onDocDown);
    document.removeEventListener("keydown", onKey);
  }
});
onBeforeUnmount(() => (open.value = false));
</script>

<template>
  <div v-if="count" ref="root" class="shells">
    <button type="button" class="s-line" aria-haspopup="menu" :aria-expanded="open" @click="open = !open">
      <span class="dot live" aria-hidden="true"></span>
      <b>{{ head }}</b>
      <span v-if="fg.length && tasks.length" class="sub"
        >{{ fg.length }} in front · {{ tasks.length }} in the background</span
      >
      <span class="sp"></span>
      <span aria-hidden="true">{{ open ? "▴" : "▾" }}</span>
    </button>
    <ul v-if="open" class="spop" role="menu" aria-label="Running shells">
      <li v-for="s in fg" :key="s.id" role="none" class="srow">
        <span class="name" :title="clip(s.label, 300)">{{ clip(s.label, 90) }}</span>
        <span class="mw-chip mw-chip--now pulse"
          ><span class="dot"></span>running {{ formatElapsed(now - s.at) }}</span
        >
        <button
          type="button"
          role="menuitem"
          class="mw-btn act"
          :disabled="pending.has(s.id)"
          title="Move this command to the background (Ctrl+B); the turn goes on"
          @click="toBackground(s.id)"
        >
          Background
        </button>
      </li>
      <li v-for="t in tasks" :key="t.id" role="none" class="srow">
        <span class="name" :title="clip(t.description, 300)">{{ clip(t.description || t.id, 90) }}</span>
        <span class="mw-chip"><span class="dot"></span>{{ kindOf(t) || "background" }}</span>
        <button
          type="button"
          role="menuitem"
          class="mw-btn act stop"
          :disabled="pending.has(t.id)"
          :aria-label="`Stop ${clip(t.description || t.id, 80)}`"
          title="Stop this task"
          @click="stop(t.id)"
        >
          ✕
        </button>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.shells {
  position: relative;
  flex: none;
  border-bottom: 1px solid var(--mw-border);
  background: var(--mw-panel2);
}
.s-line {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 5px 10px;
  font: inherit;
  font-size: 11.5px;
  color: var(--mw-fg);
  background: none;
  border: 0;
  cursor: pointer;
  text-align: left;
}
.s-line:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: -2px;
}
.s-line b {
  font-weight: 600;
}
.sub {
  color: var(--mw-muted);
}
.sp {
  flex: 1;
}
.s-line > .dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
}
/* "Now" is the fixed blue of running work, not the theme accent. */
.s-line > .dot.live {
  background: var(--mw-now);
  animation: s-pulse 1.4s infinite;
}
.spop {
  position: absolute;
  top: 100%;
  left: 8px;
  right: 8px;
  z-index: 5;
  display: grid;
  gap: 2px;
  max-height: 300px;
  margin: 2px 0 0;
  padding: 6px;
  overflow-y: auto;
  list-style: none;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 10px;
}
.srow {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto auto;
  align-items: center;
  gap: 8px;
  padding: 5px 8px;
  font-size: 12px;
  border-radius: 6px;
}
.srow:hover {
  background: var(--mw-hover);
}
.name {
  overflow: hidden;
  font-weight: 600;
  color: var(--mw-fg-emph);
  text-overflow: ellipsis;
  white-space: nowrap;
}
.act {
  padding: 1px 8px;
  font-size: 11px;
}
.stop:hover:not(:disabled) {
  color: var(--mw-error);
  border-color: var(--mw-error);
}
.pulse .dot {
  animation: s-pulse 1.4s infinite;
}
@keyframes s-pulse {
  50% {
    opacity: 0.35;
  }
}
@media (prefers-reduced-motion: reduce) {
  .s-line > .dot.live,
  .pulse .dot {
    animation: none;
  }
}
/* Phones: 44 px targets; the command text wraps because there is no hover title to read it. */
@media (max-width: 700px), (pointer: coarse) {
  .s-line {
    min-height: 44px;
    font-size: 13px;
  }
  .srow {
    min-height: 44px;
    font-size: 13px;
  }
  .name {
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .act {
    min-width: 44px;
    min-height: 44px;
    font-size: 13px;
  }
}
</style>
