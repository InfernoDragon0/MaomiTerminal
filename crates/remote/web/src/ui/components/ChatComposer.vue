<script setup lang="ts">
/**
 * The chat panel's composer (mockup chat-panel `.composer`): an auto-growing box, Enter sends and Shift+Enter breaks
 * the line, Send turns into Stop while Claude works. Paste (like the Claude Code panel):
 * - an image becomes an attachment chip (shrunk to {@link MAX_SIDE} px first: Claude reads no more, so bigger only
 *   costs tokens), removable with ✕, at most `CHAT_LIMITS.maxInputImages`;
 * - a long text paste folds into a "Pasted text · N lines" chip and is sent after the typed text.
 * The mode (Ask / Auto edit / Plan) applies at once, mid-chat too. The `picker` slot holds the model + effort picker.
 * Editor extras (card m-mwwxaoafnee0): `/` at the start lists the chat's slash commands and `@` lists the folder's
 * files (↑ ↓ to move, Enter or Tab to pick, Esc to close); the editor's selection shows as a removable chip.
 */
import {
  CHAT_LIMITS,
  type ChatCommand,
  type ChatEditorContext,
  type ChatImage,
  type ChatImageType,
  type ChatMode,
} from "@maomi/core";
import { computed, nextTick, ref, watch } from "vue";
import {
  applySuggestion,
  contextLabel,
  filterCommands,
  mentionOf,
  suggestTrigger,
  type SuggestTrigger,
} from "../composerSuggest.js";
import ChatModeMenu from "./ChatModeMenu.vue";

const props = defineProps<{
  working: boolean;
  disabled?: boolean;
  mode: ChatMode;
  modeLocked?: boolean;
  /** `false` when the picked model does not support auto mode. */
  autoAllowed?: boolean;
  /** The chat's slash commands (asked when `/` is typed first). */
  commands?: () => Promise<ChatCommand[]>;
  /** Files of the chat folder matching a query (asked while an @-mention is typed). */
  findFiles?: (query: string) => Promise<string[]>;
  /** The editor's file and selection, sent with the message unless removed. */
  context?: ChatEditorContext | null;
}>();
const emit = defineEmits<{
  send: [text: string, images: ChatImage[]];
  stop: [];
  "update:mode": [mode: ChatMode];
  /** The user removed the context chip. */
  dropContext: [];
  /** The box got focus (the panel re-reads the editor context). */
  focus: [];
}>();

/** Longest image side sent (Claude scales larger images down to this anyway). */
const MAX_SIDE = 1568;
/** A paste this long folds into a chip. */
const FOLD_LINES = 40;
const FOLD_CHARS = 4000;

interface Attachment {
  id: number;
  kind: "image" | "text";
  label: string;
  image?: ChatImage;
  preview?: string;
  text?: string;
}

const box = ref<HTMLTextAreaElement | null>(null);
const draft = ref("");
const attachments = ref<Attachment[]>([]);
const notice = ref("");
let nextId = 0;

// While Claude works, Send queues the message (the panel sends it when the turn ends).
const canSend = computed(
  () => !props.disabled && (draft.value.trim() !== "" || attachments.value.length > 0),
);

defineExpose({
  /** Puts a cancelled queued message back in the box (before what was typed since). */
  restore(text: string): void {
    draft.value = draft.value.trim() ? `${text}\n\n${draft.value}` : text;
    void nextTick(() => box.value?.focus());
  },
});

function fit(): void {
  const el = box.value;
  if (!el) return;
  el.style.height = "auto";
  el.style.height = `${el.scrollHeight}px`;
}
watch(draft, () => void nextTick(fit));

function send(): void {
  if (!canSend.value) return;
  const pasted = attachments.value.filter((a) => a.kind === "text").map((a) => a.text ?? "");
  const text = [draft.value.trim(), ...pasted].filter(Boolean).join("\n\n");
  const images = attachments.value.filter((a) => a.image).map((a) => a.image!);
  emit("send", text, images);
  draft.value = "";
  attachments.value = [];
  notice.value = "";
}

// ---- / commands and @ files -----------------------------------------------------------------------------------
interface Suggestion {
  key: string;
  label: string;
  hint: string;
  insert: string;
}
const trigger = ref<SuggestTrigger | null>(null);
const suggestions = ref<Suggestion[]>([]);
const active = ref(0);
let commandList: ChatCommand[] | null = null;
let lookup = 0;
let fileTimer: ReturnType<typeof setTimeout> | undefined;
const FILE_DEBOUNCE_MS = 120;

function closeSuggest(): void {
  trigger.value = null;
  suggestions.value = [];
  lookup++;
}

async function updateSuggest(): Promise<void> {
  const el = box.value;
  const t = el ? suggestTrigger(draft.value, el.selectionStart ?? draft.value.length) : null;
  if (!t || (t.kind === "command" ? !props.commands : !props.findFiles)) {
    closeSuggest();
    return;
  }
  trigger.value = t;
  const mine = ++lookup;
  try {
    if (t.kind === "command") {
      commandList ??= await props.commands!();
      if (mine !== lookup) return;
      suggestions.value = filterCommands(commandList, t.query).map((c) => ({
        key: c.name,
        label: `/${c.name}`,
        hint: [c.argumentHint, c.description].filter(Boolean).join(" · "),
        insert: `/${c.name}`,
      }));
    } else {
      clearTimeout(fileTimer);
      await new Promise((r) => (fileTimer = setTimeout(r, FILE_DEBOUNCE_MS)));
      if (mine !== lookup) return;
      const files = await props.findFiles!(t.query);
      if (mine !== lookup) return;
      suggestions.value = files.map((f) => ({
        key: f,
        label: f.slice(f.lastIndexOf("/") + 1),
        hint: f,
        insert: mentionOf(f),
      }));
    }
    active.value = 0;
  } catch {
    if (t.kind === "command") commandList = null;
    if (mine === lookup) suggestions.value = [];
  }
}

function pick(i: number): void {
  const t = trigger.value;
  const s = suggestions.value[i];
  const el = box.value;
  if (!t || !s || !el) return;
  const next = applySuggestion(draft.value, el.selectionStart ?? draft.value.length, t, s.insert);
  draft.value = next.text;
  closeSuggest();
  void nextTick(() => {
    el.focus();
    el.setSelectionRange(next.caret, next.caret);
  });
}

function onKeydown(e: KeyboardEvent): void {
  if (suggestions.value.length && trigger.value && !e.isComposing) {
    const n = suggestions.value.length;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      active.value = (active.value + (e.key === "ArrowDown" ? 1 : n - 1)) % n;
      return;
    }
    if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
      e.preventDefault();
      pick(active.value);
      return;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      closeSuggest();
      return;
    }
  }
  // A soft keyboard's Enter breaks the line (the Send button sends), as in other phone chats.
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing && !touchKeyboard()) {
    e.preventDefault();
    send();
  }
}
function touchKeyboard(): boolean {
  return !!globalThis.matchMedia?.("(pointer: coarse)").matches;
}

function remove(id: number): void {
  attachments.value = attachments.value.filter((a) => a.id !== id);
}

/** The file as a `data:` URL (the webview's CSP allows `data:` images, not `blob:` ones). */
function dataUrlOf(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => (typeof reader.result === "string" ? resolve(reader.result) : reject(new Error("no data")));
    reader.onerror = () => reject(reader.error ?? new Error("read failed"));
    reader.readAsDataURL(file);
  });
}

/** Reads a pasted image, shrinks it when it is larger than {@link MAX_SIDE}, as base64 without the data: prefix. */
async function readImage(file: File): Promise<ChatImage | null> {
  try {
    const img = new Image();
    img.src = await dataUrlOf(file);
    await img.decode();
    const scale = Math.min(1, MAX_SIDE / Math.max(img.naturalWidth, img.naturalHeight));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
    canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
    canvas.getContext("2d")?.drawImage(img, 0, 0, canvas.width, canvas.height);
    // Photos stay small as JPEG; screenshots (PNG, GIF, WebP) keep sharp text as PNG.
    const type: ChatImageType = file.type === "image/jpeg" ? "image/jpeg" : "image/png";
    let data = canvas.toDataURL(type, 0.9).split(",")[1] ?? "";
    if (data.length > CHAT_LIMITS.maxImageBase64)
      data = canvas.toDataURL("image/jpeg", 0.8).split(",")[1] ?? "";
    if (!data || data.length > CHAT_LIMITS.maxImageBase64) return null;
    return { mediaType: data.startsWith("/9j/") ? "image/jpeg" : type, data };
  } catch {
    return null;
  }
}

/** Adds image files (pasted, or picked with the attach button) as attachment chips. */
async function addImages(files: (File | null)[], fallbackLabel: string): Promise<void> {
  for (const file of files) {
    if (!file) continue;
    if (attachments.value.filter((a) => a.kind === "image").length >= CHAT_LIMITS.maxInputImages) {
      notice.value = `At most ${CHAT_LIMITS.maxInputImages} images per message.`;
      break;
    }
    const image = await readImage(file);
    if (!image) {
      notice.value = "That image could not be read or is too large.";
      continue;
    }
    attachments.value.push({
      id: ++nextId,
      kind: "image",
      label: file.name && file.name !== "image.png" ? file.name : fallbackLabel,
      image,
      preview: `data:${image.mediaType};base64,${image.data}`,
    });
  }
}

/** A phone has no clipboard paste for images: the attach button opens the photo picker instead. */
const fileInput = ref<HTMLInputElement | null>(null);
async function onPicked(e: Event): Promise<void> {
  const input = e.target as HTMLInputElement;
  const files = Array.from(input.files ?? []);
  input.value = "";
  await addImages(files, "Image");
}

async function onPaste(e: ClipboardEvent): Promise<void> {
  const items = Array.from(e.clipboardData?.items ?? []);
  const files = items
    .filter((i) => i.kind === "file" && i.type.startsWith("image/"))
    .map((i) => i.getAsFile());
  if (files.length > 0) {
    e.preventDefault();
    await addImages(files, "Pasted image");
    return;
  }
  const text = e.clipboardData?.getData("text/plain") ?? "";
  const lines = text.split("\n").length;
  if (lines > FOLD_LINES || text.length > FOLD_CHARS) {
    e.preventDefault();
    attachments.value.push({ id: ++nextId, kind: "text", label: `Pasted text · ${lines} lines`, text });
  }
}

const shown = ref<number | null>(null);
function toggleShown(id: number): void {
  shown.value = shown.value === id ? null : id;
}
const shownText = computed(
  () => attachments.value.find((a) => a.id === shown.value && a.kind === "text")?.text,
);
</script>

<template>
  <section class="composer" aria-label="Message Claude">
    <ul
      v-if="suggestions.length"
      id="mw-chat-suggest"
      class="sugg"
      role="listbox"
      :aria-label="trigger?.kind === 'command' ? 'Slash commands' : 'Files'"
    >
      <li
        v-for="(s, i) in suggestions"
        :id="`mw-chat-sugg-${i}`"
        :key="s.key"
        role="option"
        :aria-selected="i === active"
        :class="{ on: i === active }"
        @mousedown.prevent="pick(i)"
        @pointerdown="active = i"
        @pointerenter="$event.pointerType === 'mouse' && (active = i)"
      >
        <b>{{ s.label }}</b
        ><span>{{ s.hint }}</span>
      </li>
    </ul>
    <div v-if="attachments.length || context" class="atts">
      <span v-if="context" class="att ctx" :title="`Sent with the message: ${context.path}`">
        <span class="att-main"
          ><span class="pt" aria-hidden="true">⌖</span
          ><span class="lbl">{{ contextLabel(context) }}</span></span
        >
        <button
          type="button"
          class="x"
          :aria-label="`Don't send ${contextLabel(context)}`"
          @click="emit('dropContext')"
        >
          ✕
        </button>
      </span>
      <span v-for="a in attachments" :key="a.id" class="att">
        <button
          type="button"
          class="att-main"
          :title="a.kind === 'text' ? 'Show the pasted text' : a.label"
          @click="a.kind === 'text' && toggleShown(a.id)"
        >
          <img v-if="a.preview" class="th" :src="a.preview" alt="" />
          <span v-else class="pt" aria-hidden="true">≡</span>
          <span class="lbl">{{ a.label }}</span>
        </button>
        <button type="button" class="x" :aria-label="`Remove ${a.label}`" @click="remove(a.id)">✕</button>
      </span>
    </div>
    <pre v-if="shownText !== undefined" class="pasted">{{ shownText }}</pre>
    <label class="mw-sr-only" for="mw-chat-input">Message Claude</label>
    <textarea
      id="mw-chat-input"
      ref="box"
      v-model="draft"
      class="box"
      rows="2"
      :maxlength="CHAT_LIMITS.maxInputText"
      :disabled="disabled"
      placeholder="Message Claude (@ file, / command)"
      role="combobox"
      aria-autocomplete="list"
      :aria-expanded="suggestions.length > 0"
      aria-controls="mw-chat-suggest"
      :aria-activedescendant="suggestions.length ? `mw-chat-sugg-${active}` : undefined"
      @keydown="onKeydown"
      @paste="onPaste"
      @input="updateSuggest"
      @click="updateSuggest"
      @focus="emit('focus')"
      @blur="closeSuggest"
    ></textarea>
    <div class="row">
      <span class="pickers">
        <slot name="picker" />
        <ChatModeMenu
          :model-value="mode"
          :disabled="modeLocked"
          :auto-allowed="autoAllowed"
          @update:model-value="emit('update:mode', $event)"
        />
      </span>
      <slot name="extras" />
      <button
        type="button"
        class="mw-btn attach"
        aria-label="Attach an image"
        :disabled="disabled"
        @click="fileInput?.click()"
      >
        <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
          <path d="m13.5 7.5-5.2 5.2a3 3 0 0 1-4.2-4.2l5.4-5.4a2 2 0 0 1 2.9 2.8L7 11.2a1 1 0 0 1-1.4-1.4l4.7-4.7" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" />
        </svg>
      </button>
      <input ref="fileInput" class="file" type="file" accept="image/*" multiple tabindex="-1" @change="onPicked" />
      <span class="sp"></span>
      <slot name="beside-send" />
      <button
        v-if="working"
        type="button"
        class="mw-btn mw-btn--danger stop"
        title="Stop this turn"
        @click="emit('stop')"
      >
        Stop
      </button>
      <button
        type="button"
        class="mw-btn mw-btn--primary"
        :title="working ? 'Queue: sends when Claude finishes this turn (Enter)' : 'Send (Enter)'"
        :disabled="!canSend"
        @click="send"
      >
        {{ working ? "Queue" : "Send" }}
      </button>
    </div>
    <p v-if="notice" class="mw-note" aria-live="polite">{{ notice }}</p>
  </section>
</template>

<style scoped>
.composer {
  position: relative;
  display: grid;
  gap: 6px;
  padding: 8px 10px;
  border-top: 1px solid var(--mw-border);
}
.composer p {
  margin: 0;
}
.box {
  min-height: 54px;
  max-height: 200px;
  padding: 7px 9px;
  font: inherit;
  font-size: 12.5px;
  line-height: 1.45;
  color: var(--mw-fg-emph);
  background: var(--mw-input-bg);
  border: 1px solid var(--mw-border-strong);
  border-radius: 8px;
  outline: 0;
  resize: none;
  transition:
    border-color 0.15s,
    box-shadow 0.15s;
}
.box:focus {
  border-color: var(--mw-accent);
  box-shadow: 0 0 0 3px var(--mw-accent-soft);
}
/* Suggestions sit raised over the box (like the model picker). */
.sugg {
  position: absolute;
  left: 10px;
  right: 10px;
  bottom: calc(100% - 4px);
  z-index: 4;
  max-height: 240px;
  margin: 0;
  padding: 4px;
  overflow-y: auto;
  list-style: none;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 8px;
  box-shadow: var(--mw-shadow);
}
.sugg li {
  display: flex;
  align-items: baseline;
  gap: 8px;
  padding: 4px 8px;
  font-size: 12px;
  border-radius: 6px;
  cursor: pointer;
}
.sugg li.on {
  background: var(--mw-accent-soft);
}
.sugg b {
  flex: none;
  font: 600 12px var(--mw-font-mono);
  color: var(--mw-fg-emph);
}
.sugg span {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11.5px;
  color: var(--mw-muted);
}
.box::placeholder {
  color: var(--mw-muted);
}
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}
.file {
  display: none;
}
/* Lays its children out in `.row` as if the wrapper were not there. */
.pickers {
  display: contents;
}
.sp {
  flex: 1;
}
.atts {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
}
.att {
  display: inline-flex;
  align-items: center;
  font-size: 11.5px;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 6px;
}
.att-main {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 2px 4px 2px 2px;
  font: inherit;
  color: var(--mw-fg);
  background: none;
  border: 0;
  cursor: pointer;
}
.th {
  width: 34px;
  height: 24px;
  object-fit: cover;
  border-radius: 4px;
}
.pt {
  display: inline-grid;
  place-items: center;
  width: 24px;
  height: 24px;
  font: 600 10px var(--mw-font-mono);
  color: var(--mw-fg);
  background: var(--mw-hover);
  border-radius: 4px;
}
.lbl {
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.x {
  padding: 0 6px;
  font: inherit;
  color: var(--mw-muted);
  background: none;
  border: 0;
  cursor: pointer;
}
.x:hover {
  color: var(--mw-error);
}
.pasted {
  max-height: 140px;
  margin: 0;
  padding: 6px 8px;
  overflow: auto;
  font: 11.5px/1.45 var(--mw-font-mono);
  white-space: pre-wrap;
  background: var(--mw-code-bg);
  border-radius: 6px;
}
@media (prefers-reduced-motion: reduce) {
  .box {
    transition: none;
  }
}
/* Phones: 44 px targets, 16 px text in the box (iOS zooms the page into a smaller field), a taller suggestion list. */
@media (max-width: 700px), (pointer: coarse) {
  .composer {
    padding-bottom: max(8px, env(safe-area-inset-bottom));
  }
  .box {
    font-size: 16px;
    min-height: 48px;
    max-height: 32dvh;
  }
  .row .mw-btn {
    min-height: 44px;
    min-width: 44px;
    padding: 0 12px;
    font-size: 14px;
  }
  .x {
    min-width: 44px;
    min-height: 44px;
  }
  .att-main {
    min-height: 44px;
  }
  .th {
    width: 40px;
    height: 32px;
  }
  .sugg {
    max-height: 40dvh;
  }
  .sugg li {
    min-height: 44px;
    align-items: center;
    padding: 6px 10px;
    font-size: 14px;
  }
  .sugg span {
    font-size: 12px;
  }
}
/* Keyboard up (`mw-kb`, see remote/viewport.ts): the model and mode pickers wait until it closes, the keyboard
   covers the home indicator so its safe area is not padded, and the box grows to 30% of what is visible. */
html.mw-kb .pickers {
  display: none;
}
html.mw-kb .composer {
  padding-bottom: 8px;
}
html.mw-kb .box {
  max-height: calc(var(--app-h, 100dvh) * 0.3);
}
</style>
