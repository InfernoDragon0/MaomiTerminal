<script setup lang="ts">
/**
 * The paired page: opens the WebSocket, provides the copied chat panel's state and client, and switches between the
 * panel list, the folder picker and one chat. The browser's back button follows the screens.
 */
import { computed, onBeforeUnmount, onMounted, provide, ref, watch } from "vue";
import { createUiClient, type Panel } from "@maomi/core";
import { createWsEndpoint, wsUrl } from "../remote/endpoint.js";
import { fetchSession } from "../remote/pairing.js";
import { MAOMI_CLIENT, MAOMI_STATE, createMaomiState } from "../ui/state.js";
import ChatPanel from "../ui/components/ChatPanel.vue";
import FolderPicker from "./FolderPicker.vue";
import PanelList from "./PanelList.vue";

const emit = defineEmits<{ revoked: []; locked: [] }>();

type Route = { view: "list" } | { view: "folders" } | { view: "chat"; panelId: string };

const endpoint = createWsEndpoint({
  url: wsUrl(globalThis.location),
  checkSession: async () => {
    const s = await fetchSession((i, o) => fetch(i, o));
    if (s?.paired && s.locked) return "locked";
    return s?.paired ?? true;
  },
});
const client = createUiClient(endpoint);
const { state, stop } = createMaomiState(client, { applyThemeToDocument: true });
provide(MAOMI_STATE, state);
provide(MAOMI_CLIENT, client);

/** A newer page (another tab or device) took over; this one waits for "Use here". */
const replaced = ref(false);
const offLink = client.onMessage((msg) => {
  if (msg.type !== "link") return;
  if (msg.state === "revoked") emit("revoked");
  else if (msg.state === "locked") emit("locked");
  else if (msg.state === "replaced") replaced.value = true;
  else if (msg.state === "open") replaced.value = false;
});
function useHere(): void {
  replaced.value = false;
  endpoint.kick();
}

// ---- screens -----------------------------------------------------------------------------------------------
const route = ref<Route>({ view: "list" });
/** A panel opened from the picker before the next `remotePanels` lists it. */
const justOpened = ref<Panel | null>(null);

function go(next: Route, replace = false): void {
  route.value = next;
  const entry = { maomi: next };
  if (replace) history.replaceState(entry, "");
  else history.pushState(entry, "");
}
function onPop(e: PopStateEvent): void {
  const r = (e.state as { maomi?: Route } | null)?.maomi;
  route.value = r ?? { view: "list" };
}

const panel = computed((): Panel | null => {
  const r = route.value;
  if (r.view !== "chat") return null;
  return state.panels.find((p) => p.id === r.panelId) ?? (justOpened.value?.id === r.panelId ? justOpened.value : null);
});
// The desktop closed the open chat's pane: back to the list.
watch(
  () => [state.panels, state.initialised] as const,
  () => {
    if (route.value.view === "chat" && state.initialised && !panel.value) {
      route.value = { view: "list" };
      history.replaceState({ maomi: route.value }, "");
    }
  },
);

function openPanel(p: Panel): void {
  justOpened.value = p;
  go({ view: "chat", panelId: p.id });
}
function back(): void {
  // Leave through history so the stack matches the screens.
  if (history.state?.maomi && history.state.maomi.view !== "list") history.back();
  else route.value = { view: "list" };
}
function openedFromPicker(p: Panel): void {
  justOpened.value = p;
  // The picker entry is replaced, so Back from the chat returns to the list.
  go({ view: "chat", panelId: p.id }, true);
}

async function unpair(): Promise<void> {
  try {
    await fetch("/api/unpair", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: "{}",
    });
  } catch {
    // The token may be gone already; the pairing page follows either way.
  }
  endpoint.close();
  emit("revoked");
}

// ---- reconnect when the page comes back ----------------------------------------------------------------------
// A replaced page stays off until the user taps "Use here"; coming to the foreground alone does not take over.
const kick = (): void => {
  if (document.visibilityState !== "hidden" && !replaced.value) endpoint.kick();
};

// ---- PIN lock: touching the page counts as use (at most one frame a minute) -----------------------------------
let lastActive = 0;
const markActive = (): void => {
  const now = Date.now();
  if (now - lastActive < 60_000) return;
  lastActive = now;
  endpoint.active();
};
const activityEvents = ["pointerdown", "keydown", "scroll"] as const;

onMounted(() => {
  for (const e of activityEvents) window.addEventListener(e, markActive, { capture: true, passive: true });
  history.replaceState({ maomi: { view: "list" } }, "");
  window.addEventListener("popstate", onPop);
  document.addEventListener("visibilitychange", kick);
  window.addEventListener("online", kick);
  window.addEventListener("pageshow", kick);
  endpoint.connect();
});
onBeforeUnmount(() => {
  for (const e of activityEvents) window.removeEventListener(e, markActive, { capture: true });
  window.removeEventListener("popstate", onPop);
  document.removeEventListener("visibilitychange", kick);
  window.removeEventListener("online", kick);
  window.removeEventListener("pageshow", kick);
  offLink();
  stop();
  client.dispose();
  endpoint.close();
});
</script>

<template>
  <div class="mw-root live">
    <div v-if="replaced" class="replaced" role="status">
      <p class="mw-note">Maomi is open on another tab or device.</p>
      <button type="button" class="mw-btn mw-btn--primary" @click="useHere">Use here</button>
    </div>
    <p v-else-if="!state.initialised" class="boot mw-note" role="status">Connecting to the desktop…</p>
    <template v-else>
      <PanelList
        v-if="route.view === 'list'"
        @open="openPanel"
        @new-chat="go({ view: 'folders' })"
        @unpair="unpair"
      />
      <FolderPicker v-else-if="route.view === 'folders'" @back="back" @opened="openedFromPicker" />
      <ChatPanel v-else-if="panel" :key="panel.id" :panel="panel" @back="back" />
    </template>
    <div v-if="state.toasts.length" class="toasts" role="status">
      <p v-for="t in state.toasts" :key="t.id" :class="['toast', `toast--${t.level}`]">{{ t.message }}</p>
    </div>
    <p v-if="!replaced && state.initialised && !state.online && route.view === 'chat'" class="conn" role="status">
      Reconnecting to the desktop…
    </p>
  </div>
</template>

<style scoped>
.live {
  position: relative;
  height: 100%;
  min-height: 0;
  background: var(--mw-bg);
}
.boot {
  padding: 32px 20px;
  text-align: center;
}
.replaced {
  display: grid;
  justify-items: center;
  gap: 14px;
  padding: 48px 20px;
  text-align: center;
}.toasts {
  position: absolute;
  left: 12px;
  right: 12px;
  top: max(8px, env(safe-area-inset-top));
  z-index: 50;
  display: grid;
  gap: 6px;
  pointer-events: none;
}
.toast {
  margin: 0;
  padding: 10px 12px;
  font-size: 13px;
  color: var(--mw-fg-emph);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 10px;
  box-shadow: var(--mw-shadow);
}
.toast--error {
  border-color: var(--mw-error);
}
.toast--warn {
  border-color: var(--mw-warn);
}
.conn {
  position: absolute;
  left: 50%;
  top: max(60px, calc(env(safe-area-inset-top) + 56px));
  transform: translateX(-50%);
  z-index: 40;
  margin: 0;
  padding: 4px 12px;
  font-size: 12px;
  color: var(--mw-on-warn);
  background: var(--mw-warn);
  border-radius: 999px;
}
</style>
