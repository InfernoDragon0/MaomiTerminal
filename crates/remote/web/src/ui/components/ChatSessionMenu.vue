<script setup lang="ts">
/**
 * Own (not from AgentSummary): the chat header's "⋯" sheet, like the desktop's chats menu. New chat, Resume in
 * this folder (the desktop lists the folder's sessions and checks the pick) and Close this tab (asks first; the
 * desktop tab and its Claude process end).
 */
import { ref } from "vue";
import { formatAgo, type PastSession } from "@maomi/core";
import { errorText, safeCall, useMaomi } from "../composables.js";
import { clip } from "../view.js";

const props = defineProps<{ chatId: string }>();
const emit = defineEmits<{ closed: [] }>();

const m = useMaomi();
const open = ref(false);
const sessions = ref<PastSession[] | null>(null);
const failed = ref("");
const confirmClose = ref(false);
const busy = ref(false);

async function show(): Promise<void> {
  open.value = true;
  confirmClose.value = false;
  sessions.value = null;
  failed.value = "";
  try {
    sessions.value = await m.client.call("chatSessions", props.chatId);
  } catch (err) {
    failed.value = errorText(err);
  }
}

async function run(call: () => Promise<unknown>): Promise<boolean> {
  busy.value = true;
  const ok = await safeCall(m, call);
  busy.value = false;
  if (ok) open.value = false;
  return ok;
}

function switchTo(sessionId?: string): void {
  void run(() => m.client.call("chatSwitch", props.chatId, sessionId));
}

async function closeTab(): Promise<void> {
  if (await run(() => m.client.call("remoteClosePanel", props.chatId))) emit("closed");
}
</script>

<template>
  <button type="button" class="more" aria-label="Chat menu" @click="show">
    <svg viewBox="0 0 16 16" width="18" height="18" aria-hidden="true">
      <circle cx="3" cy="8" r="1.4" fill="currentColor" />
      <circle cx="8" cy="8" r="1.4" fill="currentColor" />
      <circle cx="13" cy="8" r="1.4" fill="currentColor" />
    </svg>
  </button>
  <div v-if="open" class="scrim" @click.self="open = false">
    <div class="sheet" role="dialog" aria-label="Chat menu">
      <button type="button" class="row strong" :disabled="busy" @click="switchTo()">＋ New chat</button>
      <p class="sect">Resume in this folder</p>
      <p v-if="failed" class="mw-note err">{{ failed }}</p>
      <p v-else-if="!sessions" class="mw-note">Loading…</p>
      <p v-else-if="!sessions.some((x) => !x.current)" class="mw-note">No other sessions in this folder.</p>
      <template v-else>
        <button
          v-for="x in sessions.filter((y) => !y.current)"
          :key="x.sessionId"
          type="button"
          class="row"
          :disabled="busy"
          @click="switchTo(x.sessionId)"
        >
          <span class="t">{{ clip(x.title, 80) || "(no prompt)" }}</span>
          <span class="when">{{ formatAgo(x.at) }}</span>
        </button>
      </template>
      <div class="foot">
        <template v-if="confirmClose">
          <p class="mw-note">Close this Claude tab on the desktop? Its Claude process ends.</p>
          <div class="pair">
            <button type="button" class="mw-btn mw-btn--danger" :disabled="busy" @click="closeTab">Close tab</button>
            <button type="button" class="mw-btn" @click="confirmClose = false">Keep it</button>
          </div>
        </template>
        <button v-else type="button" class="row danger" @click="confirmClose = true">Close this tab…</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.more {
  flex: none;
  display: grid;
  place-items: center;
  width: 44px;
  height: 44px;
  border: none;
  border-radius: 10px;
  background: none;
  color: var(--mw-fg);
}
.more:active {
  background: var(--mw-hover, var(--mw-panel2));
}
.scrim {
  position: fixed;
  inset: 0;
  z-index: 60;
  display: flex;
  align-items: flex-end;
  background: rgb(0 0 0 / 0.35);
}
.sheet {
  width: 100%;
  max-height: 80dvh;
  overflow-y: auto;
  padding: 10px 10px max(14px, env(safe-area-inset-bottom));
  background: var(--mw-panel);
  border-top: 1px solid var(--mw-border-strong);
  border-radius: 14px 14px 0 0;
  box-shadow: var(--mw-shadow);
}
.sect {
  margin: 12px 8px 4px;
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--mw-muted);
}
.row {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  min-height: 44px;
  padding: 0 10px;
  border: none;
  border-radius: 10px;
  background: none;
  color: var(--mw-fg);
  font-size: 15px;
  text-align: left;
}
.row:active {
  background: var(--mw-hover, var(--mw-panel2));
}
.row.strong {
  font-weight: 600;
  color: var(--mw-fg-emph);
}
.row.danger {
  color: var(--mw-error);
}
.t {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.when {
  flex: none;
  font-size: 12px;
  color: var(--mw-muted);
}
.mw-note {
  margin: 6px 10px;
}
.err {
  color: var(--mw-error);
}
.foot {
  margin-top: 10px;
  padding-top: 8px;
  border-top: 1px solid var(--mw-border);
}
.pair {
  display: flex;
  gap: 8px;
  padding: 4px 10px;
}
</style>
