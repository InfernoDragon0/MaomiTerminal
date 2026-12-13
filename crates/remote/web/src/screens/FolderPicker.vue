<script setup lang="ts">
/**
 * Folder picker for a new chat: the desktop's trusted / open folders (`remoteFolders()`), drill-down into one
 * (`remoteFolders(path)`), a path field, and "Open here" (`remoteOpenPanel`).
 */
import { onMounted, ref } from "vue";
import { HostCallError, type FolderDir, type FolderRoot, type Panel } from "@maomi/core";
import { useMaomi } from "../ui/composables.js";

const emit = defineEmits<{ back: []; opened: [panel: Panel] }>();
const m = useMaomi();

const roots = ref<FolderRoot[]>([]);
const dir = ref<FolderDir | null>(null);
const typed = ref("");
const error = ref("");
const loading = ref(false);
const opening = ref(false);

function explain(err: unknown): string {
  if (err instanceof HostCallError) {
    if (err.code === "untrusted") return "Open this folder once in Claude on the desktop to trust it.";
    if (err.code === "disconnected") return "Not connected to the desktop.";
    return err.message;
  }
  return err instanceof Error ? err.message : String(err);
}

function sep(path: string): string {
  return path.includes("\\") ? "\\" : "/";
}
function child(path: string, name: string): string {
  const s = sep(path);
  return path.endsWith(s) ? `${path}${name}` : `${path}${s}${name}`;
}

async function loadRoots(): Promise<void> {
  loading.value = true;
  error.value = "";
  try {
    const r = await m.client.call("remoteFolders");
    roots.value = "roots" in r ? r.roots : [];
    dir.value = null;
  } catch (err) {
    error.value = explain(err);
  } finally {
    loading.value = false;
  }
}

async function go(path: string): Promise<void> {
  loading.value = true;
  error.value = "";
  try {
    const r = await m.client.call("remoteFolders", path);
    if ("dirs" in r) {
      dir.value = r;
      typed.value = r.path;
    }
  } catch (err) {
    error.value = explain(err);
  } finally {
    loading.value = false;
  }
}

async function openHere(): Promise<void> {
  const path = dir.value?.path ?? typed.value.trim();
  if (!path || opening.value) return;
  opening.value = true;
  error.value = "";
  try {
    emit("opened", await m.client.call("remoteOpenPanel", path));
  } catch (err) {
    error.value = explain(err);
  } finally {
    opening.value = false;
  }
}

function up(): void {
  const d = dir.value;
  if (!d) return;
  if (d.parent) void go(d.parent);
  else void loadRoots();
}

onMounted(() => void loadRoots());
</script>

<template>
  <main class="pick">
    <header class="top">
      <button type="button" class="back-btn" aria-label="Back to the chat list" @click="emit('back')">
        <svg viewBox="0 0 16 16" width="18" height="18" aria-hidden="true">
          <path d="M10 3 5 8l5 5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
        </svg>
      </button>
      <h1>New chat</h1>
    </header>
    <form class="pathbar" @submit.prevent="go(typed.trim())">
      <input
        v-model="typed"
        class="mw-input"
        type="text"
        inputmode="url"
        autocapitalize="off"
        autocorrect="off"
        spellcheck="false"
        placeholder="Folder path"
        aria-label="Folder path"
      />
      <button type="submit" class="mw-btn go" :disabled="!typed.trim() || loading">Go</button>
    </form>
    <p v-if="error" class="mw-note err" role="alert">{{ error }}</p>
    <div class="body">
      <template v-if="!dir">
        <h2 class="mw-section-title">Folders on the desktop</h2>
        <p v-if="loading && !roots.length" class="mw-note pad">Loading…</p>
        <p v-else-if="!roots.length && !error" class="mw-note pad">
          The desktop has no trusted folders. Open one in Claude on the desktop first.
        </p>
        <ul class="rows">
          <li v-for="r in roots" :key="r.path">
            <button type="button" class="row" @click="go(r.path)">
              <span class="txt">
                <b class="t">{{ r.label }}</b>
                <span class="sub">{{ r.path }}</span>
              </span>
              <span class="kind">{{ r.kind === "open" ? "open" : "trusted" }}</span>
            </button>
          </li>
        </ul>
      </template>
      <template v-else>
        <button type="button" class="row up" @click="up">
          <span class="txt">
            <b class="t">Up</b>
            <span class="sub">{{ dir.path }}</span>
          </span>
        </button>
        <p v-if="!dir.dirs.length" class="mw-note pad">No subfolders.</p>
        <ul class="rows">
          <li v-for="name in dir.dirs" :key="name">
            <button type="button" class="row" @click="go(child(dir.path, name))">
              <span class="txt"><b class="t">{{ name }}</b></span>
            </button>
          </li>
        </ul>
      </template>
    </div>
    <footer class="foot">
      <button
        type="button"
        class="mw-btn mw-btn--primary open"
        :disabled="opening || (!dir && !typed.trim())"
        @click="openHere"
      >
        {{ opening ? "Opening…" : "Open here" }}
      </button>
    </footer>
  </main>
</template>

<style scoped>
.pick {
  display: flex;
  flex-direction: column;
  width: 100%;
  max-width: 640px;
  height: 100%;
  min-height: 0;
  margin: 0 auto;
}
.top {
  flex: none;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: max(6px, env(safe-area-inset-top)) 12px 4px 4px;
}
h1 {
  margin: 0;
  font-size: 18px;
  color: var(--mw-heading);
}
.back-btn {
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
.pathbar {
  flex: none;
  display: flex;
  gap: 8px;
  padding: 4px 12px 8px;
}
.pathbar .mw-input {
  flex: 1;
  min-height: 44px;
  padding: 0 12px;
  font-size: 16px;
  font-family: var(--mw-font-mono);
}
.go {
  min-height: 44px;
  min-width: 56px;
  font-size: 14px;
}
.err {
  margin: 0 12px 4px;
  padding: 8px 10px;
  color: var(--mw-error);
  background: color-mix(in srgb, var(--mw-error) 10%, transparent);
  border-radius: 8px;
}
.body {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 0 12px;
  overflow-y: auto;
}
.pad {
  margin: 8px 4px;
}
.rows {
  display: grid;
  gap: 6px;
  margin: 0;
  padding: 0;
  list-style: none;
}
.row {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  min-height: 52px;
  padding: 8px 14px;
  font: inherit;
  text-align: left;
  color: var(--mw-fg);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border);
  border-radius: 10px;
  cursor: pointer;
}
.row:active {
  background: var(--mw-hover);
}
.up {
  flex: none;
}
.txt {
  flex: 1;
  min-width: 0;
  display: grid;
  gap: 1px;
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
  font-size: 11.5px;
  color: var(--mw-muted);
}
.kind {
  flex: none;
  font-size: 11px;
  color: var(--mw-muted);
}
.foot {
  flex: none;
  padding: 8px 12px max(12px, env(safe-area-inset-bottom));
  border-top: 1px solid var(--mw-border);
}
.open {
  width: 100%;
  min-height: 48px;
  font-size: 15px;
}
</style>
