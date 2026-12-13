<script setup lang="ts">
/**
 * The chat panel's /mcp (card m-mwxg5a4hv6jo): the chat's MCP servers with their status (read only on the remote page: no
 * reconnect or switch). Opens
 * above the composer with `show()`; the list is read fresh on every open and after each change.
 */
import type { ChatMcpServer } from "@maomi/core";
import { ref } from "vue";
import { mcpServerLine } from "../chatControls.js";
import { errorText } from "../composables.js";
import { clip } from "../view.js";


const props = defineProps<{ load: () => Promise<ChatMcpServer[]> }>();

const open = ref(false);
const loading = ref(false);
const servers = ref<ChatMcpServer[]>([]);
const error = ref("");
async function refresh(): Promise<void> {
  loading.value = true;
  error.value = "";
  try {
    servers.value = await props.load();
  } catch (err) {
    error.value = errorText(err);
  } finally {
    loading.value = false;
  }
}

defineExpose({
  /** Opens the panel and reads the list (the `/mcp` command). */
  show: () => {
    open.value = true;
    void refresh();
  },
});
</script>

<template>
  <section v-if="open" class="mcp" aria-label="MCP servers">
    <header class="mcp-head">
      <b>MCP servers</b>
      <span class="sub">{{ loading ? "reading…" : `${servers.length}` }}</span>
      <span class="sp"></span>
      <button
        type="button"
        class="mw-btn tiny"
        :disabled="loading"
        title="Read the list again"
        @click="refresh"
      >
        Refresh
      </button>
      <button type="button" class="x" aria-label="Close" title="Close" @click="open = false">✕</button>
    </header>
    <p v-if="error" class="err">{{ clip(error, 300) }}</p>
    <p v-if="!loading && !servers.length && !error" class="none">This chat has no MCP servers.</p>
    <ul class="rows">
      <li v-for="s in servers" :key="s.name" class="row">
        <span :class="['dot', `dot--${s.status}`]" aria-hidden="true"></span>
        <span class="name" :title="s.name">{{ clip(s.name, 80) }}</span>
        <span class="meta">{{ mcpServerLine(s) }}</span>
        <p v-if="s.error" class="row-err">{{ clip(s.error, 300) }}</p>
      </li>
    </ul>
  </section>
</template>

<style scoped>
.mcp {
  flex: none;
  margin: 0 8px 6px;
  padding: 8px 10px;
  font-size: 12px;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 10px;
}
.mcp-head {
  display: flex;
  align-items: center;
  gap: 8px;
}
.sub,
.meta,
.none {
  color: var(--mw-muted);
}
.sp {
  flex: 1;
}
.tiny {
  padding: 1px 8px;
  font-size: 11px;
}
.x {
  padding: 0 4px;
  font: inherit;
  color: var(--mw-muted);
  background: none;
  border: 0;
  cursor: pointer;
}
.x:hover {
  color: var(--mw-fg-emph);
}
.rows {
  display: grid;
  gap: 2px;
  max-height: 260px;
  margin: 6px 0 0;
  padding: 0;
  overflow-y: auto;
  list-style: none;
}
.row {
  display: grid;
  grid-template-columns: auto minmax(0, max-content) minmax(0, 1fr);
  align-items: center;
  gap: 2px 8px;
  padding: 4px 2px;
}
.row + .row {
  border-top: 1px solid var(--mw-border);
}
.name {
  overflow: hidden;
  font-weight: 600;
  color: var(--mw-fg-emph);
  text-overflow: ellipsis;
  white-space: nowrap;
}
.meta {
  overflow: hidden;
  font-size: 11px;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.none,
.err {
  margin: 6px 0 0;
}
.err,
.row-err {
  color: var(--mw-error);
}
.row-err {
  grid-column: 2 / -1;
  margin: 0;
  font-size: 11px;
  overflow-wrap: anywhere;
}
/* Fixed status colours: ok green, failed red, sign-in amber, connecting the "now" blue, off grey. */
.dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--mw-muted);
}
.dot--connected {
  background: var(--mw-ok);
}
.dot--failed {
  background: var(--mw-error);
}
.dot--needs-auth {
  background: var(--mw-warn);
}
.dot--pending {
  background: var(--mw-now);
}
/* Phones: 44 px targets; the server name wraps because there is no hover title. */
@media (max-width: 700px), (pointer: coarse) {
  .tiny,
  .x {
    min-width: 44px;
    min-height: 44px;
  }
  .name {
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .mcp {
    font-size: 13px;
  }
}
</style>
