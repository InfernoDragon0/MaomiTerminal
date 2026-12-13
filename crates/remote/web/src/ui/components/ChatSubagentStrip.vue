<script setup lang="ts">
/**
 * "N subagents running" under the chat's session bar and Working-on strip (card m-mwx8vrsqtpwh). The dropdown lists
 * the session's subagents, running ones first; picking one opens its transcript in the panel. Shown while any
 * subagent runs or one is open.
 */
import { formatElapsed, formatTokens, type Subagent } from "@maomi/core";
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { clip } from "../view.js";
import ModelBadge from "./ModelBadge.vue";

const props = defineProps<{ subagents: Subagent[]; openId: string | null }>();
const emit = defineEmits<{ open: [agentId: string] }>();

const running = computed(() => props.subagents.filter((s) => s.status !== "done"));
/** Running first (oldest start first), then finished ones, newest end first. */
const listed = computed(() => [
  ...running.value.slice().sort((a, b) => a.startedAt - b.startedAt),
  ...props.subagents
    .filter((s) => s.status === "done")
    .sort((a, b) => (b.endedAt ?? b.startedAt) - (a.endedAt ?? a.startedAt)),
]);
const label = (s: Subagent) => s.description || s.agentType || "Subagent";
const meta = (s: Subagent) =>
  [s.status !== "done" && s.activity ? clip(s.activity, 60) : "", formatElapsed(s.elapsedMs), `${formatTokens(s.tokens)} tokens`]
    .filter(Boolean)
    .join(" · ");
const head = computed(() => {
  const n = running.value.length;
  if (n) return `${n} ${n === 1 ? "subagent" : "subagents"} running`;
  return `${props.subagents.length} ${props.subagents.length === 1 ? "subagent" : "subagents"}`;
});

const open = ref(false);
const root = ref<HTMLElement | null>(null);
function pick(s: Subagent): void {
  open.value = false;
  emit("open", s.agentId);
}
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
  <div v-if="running.length || openId" ref="root" class="subs">
    <button type="button" class="s-line" aria-haspopup="menu" :aria-expanded="open" @click="open = !open">
      <span :class="['dot', { live: running.length > 0 }]" aria-hidden="true"></span>
      <b>{{ head }}</b>
      <span class="sp"></span>
      <span aria-hidden="true">{{ open ? "▴" : "▾" }}</span>
    </button>
    <ul v-if="open" class="spop" role="menu" aria-label="Subagents">
      <li
        v-for="s in listed"
        :key="s.agentId"
        role="menuitem"
        tabindex="0"
        :class="['srow', { sel: s.agentId === openId }]"
        @click="pick(s)"
        @keydown.enter="pick(s)"
      >
        <span class="name" :title="clip(label(s), 300)">{{ clip(label(s), 80) }}</span>
        <ModelBadge v-if="s.model" class="model" :model="s.model" />
        <span v-if="s.status !== 'done'" class="mw-chip mw-chip--now pulse"><span class="dot"></span>running</span>
        <span v-else class="mw-chip mw-chip--ok"><span class="dot"></span>done</span>
        <span class="meta mw-num">{{ meta(s) }}</span>
      </li>
    </ul>
  </div>
</template>

<style scoped>
.subs {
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
.sp {
  flex: 1;
}
.s-line > .dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--mw-muted);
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
  gap: 2px 8px;
  padding: 6px 8px;
  font-size: 12px;
  border: 1px solid transparent;
  border-radius: 6px;
  cursor: pointer;
}
.srow:hover,
.srow:focus-visible {
  background: var(--mw-hover);
  outline: none;
}
/* Design rule s-mvbyv34vb4ex: selection = accent-soft fill + thin accent ring, never a left stripe. */
.srow.sel {
  background: var(--mw-accent-soft);
  border-color: var(--mw-accent);
}
.name {
  overflow: hidden;
  font-weight: 600;
  color: var(--mw-fg-emph);
  text-overflow: ellipsis;
  white-space: nowrap;
}
.meta {
  grid-column: 1 / -1;
  font-size: 11px;
  color: var(--mw-muted);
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
</style>
