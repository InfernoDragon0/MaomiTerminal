<script setup lang="ts">
/** Home: the desktop's open Claude panels, live from `remotePanels`; tap one to open its chat. */
import { computed, ref } from "vue";
import type { Panel, PanelStatus } from "@maomi/core";
import { useMaomi } from "../ui/composables.js";
import { clip } from "../ui/view.js";

const emit = defineEmits<{ open: [panel: Panel]; newChat: []; unpair: [] }>();
const m = useMaomi();

const STATUS_TEXT: Record<PanelStatus, string> = {
  none: "Not started",
  idle: "Idle",
  working: "Working",
  waiting: "Needs your answer",
  error: "Error",
};

const panels = computed(() => m.state.panels);
const menuOpen = ref(false);
const unpairing = ref(false);

function folder(p: Panel): string {
  return p.cwd.split(/[\\/]/).filter(Boolean).pop() ?? p.cwd;
}
function title(p: Panel): string {
  return clip(p.title || folder(p), 80);
}
function unpair(): void {
  unpairing.value = true;
  emit("unpair");
}
</script>

<template>
  <main class="list">
    <header class="top">
      <h1>Claude chats</h1>
      <button
        type="button"
        class="menu-btn"
        aria-label="Device menu"
        :aria-expanded="menuOpen"
        @click="menuOpen = !menuOpen"
      >
        <svg viewBox="0 0 16 16" width="20" height="20" aria-hidden="true">
          <circle cx="8" cy="3" r="1.4" fill="currentColor" /><circle cx="8" cy="8" r="1.4" fill="currentColor" /><circle cx="8" cy="13" r="1.4" fill="currentColor" />
        </svg>
      </button>
      <div v-if="menuOpen" class="menu" role="menu">
        <p class="who">This device: <b>{{ m.state.device?.name ?? "unknown" }}</b></p>
        <button type="button" class="mw-btn mw-btn--danger item" role="menuitem" :disabled="unpairing" @click="unpair">
          Unpair this device
        </button>
      </div>
    </header>
    <p v-if="!m.state.online" class="mw-note offline" role="status">Reconnecting to the desktop…</p>
    <ul v-if="panels.length" class="rows">
      <li v-for="p in panels" :key="p.id">
        <button type="button" :class="['row', { waiting: p.status === 'waiting' }]" @click="emit('open', p)">
          <span :class="['dot', `dot--${p.status}`]" aria-hidden="true"></span>
          <span class="txt">
            <b class="t">{{ title(p) }}</b>
            <span class="sub">{{ clip(p.cwd, 100) }}</span>
          </span>
          <span :class="['st', `st--${p.status}`]">{{ STATUS_TEXT[p.status] }}</span>
        </button>
      </li>
    </ul>
    <p v-else class="empty mw-note">No Claude chats are open on the desktop. Start one with New chat.</p>
    <footer class="foot">
      <button type="button" class="mw-btn mw-btn--primary new" @click="emit('newChat')">New chat</button>
    </footer>
  </main>
</template>

<style scoped>
.list {
  position: relative;
  display: flex;
  flex-direction: column;
  width: 100%;
  max-width: 640px;
  min-height: 0;
  height: 100%;
  margin: 0 auto;
}
.top {
  position: relative;
  flex: none;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: max(10px, env(safe-area-inset-top)) 8px 8px 16px;
}
h1 {
  flex: 1;
  margin: 0;
  font-size: 18px;
  color: var(--mw-heading);
}
.menu-btn {
  display: grid;
  place-items: center;
  width: 44px;
  height: 44px;
  color: var(--mw-fg-emph);
  background: none;
  border: 0;
  border-radius: 10px;
  cursor: pointer;
}
.menu {
  position: absolute;
  top: calc(100% - 4px);
  right: 8px;
  z-index: 5;
  display: grid;
  gap: 8px;
  min-width: 220px;
  padding: 10px;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 12px;
  box-shadow: var(--mw-shadow);
}
.who {
  margin: 0;
  font-size: 12px;
  color: var(--mw-muted);
  overflow-wrap: anywhere;
}
.item {
  min-height: 44px;
  font-size: 14px;
}
.offline {
  margin: 0;
  padding: 6px 16px;
  color: var(--mw-warn);
}
.rows {
  flex: 1;
  min-height: 0;
  display: grid;
  align-content: start;
  gap: 8px;
  margin: 0;
  padding: 4px 12px 12px;
  overflow-y: auto;
  list-style: none;
}
.row {
  display: flex;
  align-items: center;
  gap: 12px;
  width: 100%;
  min-height: 64px;
  padding: 10px 14px;
  font: inherit;
  text-align: left;
  color: var(--mw-fg);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border);
  border-radius: 12px;
  cursor: pointer;
}
.row:active {
  background: var(--mw-hover);
}
/* A prompt waits for an answer: the row carries the warn colour. */
.row.waiting {
  border-color: var(--mw-warn);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--mw-warn) 16%, transparent);
}
.txt {
  flex: 1;
  min-width: 0;
  display: grid;
  gap: 2px;
}
.t,
.sub {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.t {
  font-size: 15px;
  color: var(--mw-fg-emph);
}
.sub {
  font-size: 11.5px;
  color: var(--mw-muted);
}
.dot {
  flex: none;
  width: 11px;
  height: 11px;
  border-radius: 50%;
  background: var(--mw-muted);
}
.dot--working {
  background: var(--mw-now);
}
.dot--waiting {
  background: var(--mw-warn);
  animation: pulse 1.4s ease-in-out infinite;
}
.dot--error {
  background: var(--mw-error);
}
.dot--idle {
  background: var(--mw-ok);
}
.dot--none {
  background: transparent;
  border: 1.5px solid var(--mw-muted);
}
@keyframes pulse {
  50% {
    box-shadow: 0 0 0 5px color-mix(in srgb, var(--mw-warn) 25%, transparent);
  }
}
@media (prefers-reduced-motion: reduce) {
  .dot--waiting {
    animation: none;
  }
}
.st {
  flex: none;
  font-size: 12px;
  color: var(--mw-muted);
}
.st--waiting {
  color: var(--mw-warn);
  font-weight: 700;
}
.st--working {
  color: var(--mw-now);
}
.st--error {
  color: var(--mw-error);
}
.empty {
  padding: 24px 20px;
  text-align: center;
}
.foot {
  flex: none;
  padding: 8px 12px max(12px, env(safe-area-inset-bottom));
  border-top: 1px solid var(--mw-border);
}
.new {
  width: 100%;
  min-height: 48px;
  font-size: 15px;
}
</style>
