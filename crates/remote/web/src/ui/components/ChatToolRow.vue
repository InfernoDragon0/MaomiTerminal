<script setup lang="ts">
/**
 * One tool call of the chat timeline (mockup `.fold.tool`): name, input summary and what it did (+12 −4,
 * 212 lines, 8 hits, failed, running 8s) on one line. Opening it fetches the full input and, when the preview
 * was cut, the full result with `getTranscriptBlock` (once; kept while the timeline is shown, D105).
 */
import type { TranscriptBlock, TranscriptToolEntry } from "@maomi/core";
import { computed, ref, watch } from "vue";
import { boardToolRow, useBoardRefs } from "../chatBoard.js";
import { linkTarget, useChatLinks } from "../chatLinks.js";
import { useChatBackground } from "../chatSession.js";
import { prettyJson, shortSecs } from "../chatTimeline.js";
import { toolInputView } from "../chatToolView.js";
import { useBlockLoader } from "../transcriptPages.js";
import { clip } from "../view.js";
import ChatClipText from "./ChatClipText.vue";
import ChatFold from "./ChatFold.vue";
import ChatToolShots from "./ChatToolShots.vue";

const props = withDefaults(
  defineProps<{ entry: TranscriptToolEntry; open: boolean; live?: boolean; now: number }>(),
  {
    live: false,
  },
);
const emit = defineEmits<{ "update:open": [open: boolean] }>();

const load = useBlockLoader();
const input = ref<TranscriptBlock | null>(null);
const output = ref<TranscriptBlock | null>(null);

watch(
  () => [props.open, props.entry.result?.truncated] as const,
  async ([open]) => {
    if (!open) return;
    const e = props.entry;
    if (!input.value?.ok) input.value = await load(e.inputRef);
    if (e.result?.truncated && !output.value?.ok) output.value = await load(e.result.ref);
  },
  { immediate: true },
);

const inputText = computed(() => {
  const b = input.value;
  if (!b) return props.entry.input;
  return b.ok ? prettyJson(b.text) : props.entry.input;
});
const outputText = computed(() => {
  const r = props.entry.result;
  if (!r) return "";
  const b = output.value;
  return b?.ok ? b.text : r.preview;
});
const failed = computed(() => props.entry.status === "error");

// The opened input reads as what the call does (command, diff, fields); `raw` shows the JSON.
const raw = ref(false);
const view = computed(() => {
  const b = input.value;
  return b?.ok ? toolInputView(props.entry.name, b.text) : null;
});
const MAX_DIFF_LINES = 300;
const shownHunks = computed(() => {
  const v = view.value;
  if (v?.kind !== "diff") return [];
  let left = MAX_DIFF_LINES;
  return v.hunks.map((h) => {
    const part = h.slice(0, Math.max(0, left));
    left -= part.length;
    return part;
  });
});
const hiddenLines = computed(() => {
  const v = view.value;
  if (v?.kind !== "diff") return 0;
  return Math.max(0, v.hunks.reduce((n, h) => n + h.length, 0) - MAX_DIFF_LINES);
});

// The file a Read / Edit / Write works on opens in its own tab, when the chat provides an opener.
const links = useChatLinks();
const fileTarget = computed(() => {
  const p = props.entry.path;
  const t = p && links ? linkTarget(p, links.cwd()) : null;
  return t?.kind === "file" ? t : null;
});
function openFile(): void {
  if (fileTarget.value) links?.open(fileTarget.value);
}
// Edits open as a diff in the editor (card m-mwwxaoafnee0): the file's HEAD next to its working copy.
const EDIT_TOOLS = new Set(["Edit", "MultiEdit", "Write", "NotebookEdit"]);
const canDiff = computed(() => !!fileTarget.value && !!links?.diff && EDIT_TOOLS.has(props.entry.name));
function openDiff(): void {
  if (props.entry.path) links?.diff?.(props.entry.path);
}

// A shell call that has run a while offers Background (Ctrl+B) in the chat panel (card m-mwxfy59gbblk).
const BACKGROUND_AFTER_MS = 5_000;
const toBackground = useChatBackground();
const sent = ref(false);
const canBackground = computed(
  () =>
    !!toBackground &&
    props.live &&
    !sent.value &&
    (props.entry.name === "Bash" || props.entry.name === "PowerShell") &&
    props.now - props.entry.at >= BACKGROUND_AFTER_MS,
);
function moveToBackground(): void {
  sent.value = true;
  void toBackground?.(props.entry.id).then((ok) => {
    if (!ok) sent.value = false;
  });
}

// A maomi-board call reads as a short Board row (card m-mwwy8vqb2oui); it folds open to the raw call.
const refs = useBoardRefs();
const board = computed(() => boardToolRow(props.entry.name, props.entry.input, refs?.board() ?? null));
// A saved or shown mockup opens in the dashboard's Mockups tab (Colab joins once the host can open the studio).
const canOpenMockup = computed(() => !!refs?.board()?.projectKey);
function openMockup(): void {
  const key = refs?.board()?.projectKey;
  if (key && board.value?.mockupId) refs?.openMockup(key, board.value.mockupId);
}
</script>

<template>
  <ChatFold
    :variant="board ? (board.review ? 'tool board rev' : 'tool board') : 'tool'"
    :open="open"
    :live="live"
    @update:open="emit('update:open', $event)"
  >
    <template v-if="board" #head>
      <span class="name name--board" :title="entry.name">Board</span>
      <span class="arg arg--board" :title="board.label">{{ board.label }}</span>
      <span class="meta">
        <span
          v-if="board.mockupId && canOpenMockup"
          class="mk-open"
          role="button"
          tabindex="0"
          title="Open this mockup in the Mockups tab"
          @click.stop="openMockup"
          @keydown.enter.stop.prevent="openMockup"
          ><span aria-hidden="true">🖼</span> Open</span
        >
        <span v-if="board.meta">{{ board.meta }}</span>
        <span v-if="failed" class="mw-chip mw-chip--err"><span class="dot"></span>failed</span>
        <span v-else-if="live" class="mw-chip mw-chip--now pulse"
          ><span class="dot"></span>running {{ shortSecs(now - entry.at) }}</span
        >
      </span>
    </template>
    <template v-else #head>
      <span class="name" :title="entry.name">{{ clip(entry.name, 60) }}</span>
      <span
        v-if="fileTarget"
        class="arg arg--file"
        role="link"
        :title="`Open ${clip(entry.path, 400)} in a tab`"
        @click.stop="openFile"
        >{{ clip(entry.input, 200) }}</span
      >
      <span v-else-if="entry.description" class="arg arg--desc" :title="clip(entry.input, 400)">{{
        clip(entry.description, 200)
      }}</span>
      <span v-else class="arg" :title="clip(entry.input, 400)">{{ clip(entry.input, 200) }}</span>
      <span class="meta mw-num">
        <template v-if="entry.added !== undefined || entry.removed !== undefined">
          <span class="add">+{{ entry.added ?? 0 }}</span
          ><span class="del">−{{ entry.removed ?? 0 }}</span>
        </template>
        <span v-else-if="entry.lines !== undefined">{{ entry.lines }} lines</span>
        <span v-else-if="entry.hits !== undefined">{{ entry.hits }} hits</span>
        <span v-if="failed" class="mw-chip mw-chip--err"><span class="dot"></span>failed</span>
        <span v-else-if="live" class="mw-chip mw-chip--now pulse"
          ><span class="dot"></span>running {{ shortSecs(now - entry.at) }}</span
        >
        <span
          v-if="canBackground"
          class="mk-open"
          role="button"
          tabindex="0"
          title="Move this command to the background (Ctrl+B); the turn goes on"
          @click.stop="moveToBackground"
          @keydown.enter.stop.prevent="moveToBackground"
          >Background</span
        >
      </span>
    </template>
    <div class="io">
      <div class="lab">
        <span>Input</span>
        <span class="lab-r">
          <span class="mono">{{ clip(entry.name, 60) }}</span>
          <button
            v-if="view && view.kind !== 'json'"
            type="button"
            class="mw-btn open-file"
            :aria-pressed="raw"
            title="Show the call's input as the raw JSON"
            @click="raw = !raw"
          >
            {{ raw ? "Readable" : "Raw" }}
          </button>
          <button v-if="canDiff" type="button" class="mw-btn open-file" @click="openDiff">Open diff ↗</button>
          <button v-if="fileTarget" type="button" class="mw-btn open-file" @click="openFile">
            Open file ↗
          </button>
        </span>
      </div>
      <p v-if="input && !input.ok" class="mw-note err">
        Could not load the input: {{ clip(input.error, 200) }}
      </p>
      <template v-if="view && !raw">
        <ChatClipText v-if="view.kind === 'code'" class="code" :text="view.text" />
        <div v-else-if="view.kind === 'diff'" class="diff">
          <div v-for="(h, hi) in shownHunks" :key="hi" class="hunk">
            <div v-for="(l, li) in h" :key="li" :class="['dl', l.sign === '-' ? 'del' : 'add']">
              <span class="sg" aria-hidden="true">{{ l.sign === "-" ? "−" : "+" }}</span
              >{{ l.text || " " }}
            </div>
          </div>
          <p v-if="hiddenLines" class="mw-note">{{ hiddenLines }} more lines (Raw shows all)</p>
        </div>
        <dl v-else-if="view.kind === 'fields'" class="fields">
          <template v-for="f in view.rows" :key="f.label"
            ><dt>{{ f.label }}</dt>
            <dd>{{ clip(f.value, 600) }}</dd></template
          >
        </dl>
        <ChatClipText v-else :text="view.text" />
      </template>
      <ChatClipText v-else :text="inputText" />
      <template v-if="entry.result">
        <div class="lab sep">
          <span>Output</span>
          <span v-if="failed" class="mw-chip mw-chip--err"><span class="dot"></span>failed</span>
        </div>
        <p v-if="output && !output.ok" class="mw-note err">
          Could not load the full output: {{ clip(output.error, 200) }}
        </p>
        <ChatClipText
          :text="outputText"
          :bytes="entry.result.bytes"
          :cut="!!(output?.ok && output.truncated)"
        />
      </template>
      <p v-else class="mw-note none">{{ live ? "Running…" : "No result on this page yet." }}</p>
    </div>
  </ChatFold>
  <ChatToolShots :entry="entry" />
</template>

<style scoped>
.name {
  flex: none;
  min-width: 52px;
  max-width: 40%;
  overflow: hidden;
  font: 600 11.5px var(--mw-font-mono);
  color: var(--mw-fg-emph);
  text-overflow: ellipsis;
  white-space: nowrap;
}
.arg {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  font: 12px var(--mw-font-mono);
  color: var(--mw-fg);
  text-overflow: ellipsis;
  white-space: nowrap;
}
.arg--file {
  cursor: pointer;
}
/* The call's description as the headline (the command shows when the row opens). */
.arg--desc {
  font-family: inherit;
  color: var(--mw-fg);
}
/* Opened input: a diff of an edit (fixed ok / error colours), fields of a read or search. */
.diff {
  display: grid;
  gap: 6px;
  max-height: 420px;
  overflow: auto;
  font: 11.5px/1.5 var(--mw-font-mono);
}
.hunk {
  border: 1px solid var(--mw-border);
  border-radius: 6px;
  overflow: hidden;
}
.dl {
  padding: 0 8px 0 4px;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.dl .sg {
  display: inline-block;
  width: 14px;
  opacity: 0.7;
  user-select: none;
}
.dl.del {
  color: color-mix(in srgb, var(--mw-error) 80%, var(--mw-fg));
  background: color-mix(in srgb, var(--mw-error) 12%, transparent);
}
.dl.add {
  color: color-mix(in srgb, var(--mw-ok) 80%, var(--mw-fg));
  background: color-mix(in srgb, var(--mw-ok) 12%, transparent);
}
.fields {
  display: grid;
  grid-template-columns: max-content minmax(0, 1fr);
  gap: 2px 10px;
  margin: 0;
  font-size: 12px;
}
.fields dt {
  color: var(--mw-muted);
}
.fields dd {
  margin: 0;
  font-family: var(--mw-font-mono);
  overflow-wrap: anywhere;
}
/* A saved or shown mockup's Open control, in the row's meta corner. */
.mk-open {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 1px 7px;
  font-size: 11px;
  font-weight: 600;
  color: var(--mw-fg);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 5px;
  cursor: pointer;
}
.mk-open:hover {
  border-color: var(--mw-accent);
}
.mk-open:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: 1px;
}
/* Board rows (mockup v16 .fold.board): the accent name, a plain-text line; review requests in amber. */
.name--board {
  color: var(--mw-accent);
}
.board.rev .name--board {
  color: var(--mw-warn);
}
.arg--board {
  font-family: inherit;
}
.arg--file:hover {
  color: var(--mw-accent-bright, var(--mw-accent));
  text-decoration: underline;
}
.lab-r {
  display: inline-flex;
  align-items: center;
  gap: 8px;
}
.open-file {
  padding: 1px 8px;
  font-size: 11px;
  letter-spacing: 0;
  text-transform: none;
}
.meta {
  display: inline-flex;
  flex: none;
  align-items: center;
  gap: 6px;
  font-size: 11.5px;
  color: var(--mw-muted);
}
.add {
  font-weight: 600;
  color: var(--mw-ok);
}
.del {
  font-weight: 600;
  color: var(--mw-error);
}
.pulse .dot {
  animation: ctr-pulse 1.4s infinite;
}
@keyframes ctr-pulse {
  50% {
    opacity: 0.35;
  }
}
.io {
  margin: 2px 0 4px;
  overflow: hidden;
  background: var(--mw-panel);
  border: 1px solid var(--mw-border-strong);
  border-radius: var(--mw-radius-card-sm);
}
.lab {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 4px 10px;
  font-size: 10.5px;
  font-weight: 600;
  letter-spacing: 0.5px;
  text-transform: uppercase;
  color: var(--mw-muted);
  background: var(--mw-panel2);
  border-bottom: 1px solid var(--mw-border);
}
.lab.sep {
  border-top: 1px solid var(--mw-border);
}
.lab .mono,
.lab .mw-chip {
  font-family: var(--mw-font-mono);
  text-transform: none;
  letter-spacing: 0;
}
.io .mw-note {
  margin: 0;
  padding: 6px 10px;
  font-size: 11.5px;
}
.err {
  color: var(--mw-error);
}
@media (prefers-reduced-motion: reduce) {
  .pulse .dot {
    animation: none;
  }
}
</style>
