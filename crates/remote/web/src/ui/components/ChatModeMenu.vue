<script setup lang="ts">
/**
 * The composer's permission-mode dropdown (Ask / Auto edit / Plan / Auto), in the model picker's style: the button
 * shows the mode's icon and name in its colour (Auto edit blue, Plan purple, Auto pink); the list explains each.
 */
import type { ChatMode } from "@maomi/core";
import { onBeforeUnmount, ref, watch } from "vue";
import ChatModeIcon from "./ChatModeIcon.vue";

const props = defineProps<{
  modelValue: ChatMode;
  disabled?: boolean;
  /** `false` when the picked model does not support auto mode. */
  autoAllowed?: boolean;
}>();
const emit = defineEmits<{ "update:modelValue": [mode: ChatMode] }>();

const MODES: readonly { value: ChatMode; label: string; desc: string }[] = [
  { value: "default", label: "Ask", desc: "Claude asks before edits and commands" },
  { value: "acceptEdits", label: "Auto edit", desc: "File edits apply without asking; commands still ask" },
  { value: "plan", label: "Plan", desc: "Claude plans first and asks you to approve the plan" },
  { value: "auto", label: "Auto", desc: "Claude decides; a safety check reviews risky actions first" },
];

const open = ref(false);
const root = ref<HTMLElement | null>(null);
const current = () => MODES.find((m) => m.value === props.modelValue) ?? MODES[0]!;
const blocked = (m: ChatMode) => m === "auto" && props.autoAllowed === false;

function pick(m: ChatMode): void {
  if (blocked(m)) return;
  open.value = false;
  if (m !== props.modelValue) emit("update:modelValue", m);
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
  <span ref="root" class="mm">
    <button
      type="button"
      :class="['pick', `m--${modelValue}`]"
      aria-haspopup="listbox"
      :aria-expanded="open"
      :disabled="disabled"
      :title="`Permission mode: ${current().desc}`"
      @click="open = !open"
    >
      <ChatModeIcon class="ico" :mode="modelValue" /><b>{{ current().label }}</b> ▾
    </button>
    <ul v-if="open" class="mpop" role="listbox" aria-label="Permission mode">
      <li
        v-for="m in MODES"
        :key="m.value"
        role="option"
        :aria-selected="m.value === modelValue"
        :aria-disabled="blocked(m.value) || undefined"
        :class="['mrow', `m--${m.value}`, { sel: m.value === modelValue, off: blocked(m.value) }]"
        :title="blocked(m.value) ? 'This model does not support auto mode' : undefined"
        @click="pick(m.value)"
      >
        <ChatModeIcon class="ico" :mode="m.value" />
        <b>{{ m.label }}</b>
        <span class="desc">{{ blocked(m.value) ? "Not available with this model" : m.desc }}</span>
      </li>
    </ul>
  </span>
</template>

<style scoped>
.mm {
  display: inline-flex;
}
/* Fixed mode colours: Auto edit the "now" blue, Plan purple, Auto the rainbow; Ask the plain text colour. */
.m--default {
  --k: var(--mw-fg-emph);
}
.m--acceptEdits {
  --k: var(--mw-now);
}
.m--plan {
  --k: var(--mw-model-opus);
}
.m--auto {
  --k: var(--mw-c3);
}
.pick {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 3px 8px;
  font: inherit;
  font-size: 11.5px;
  color: var(--mw-fg);
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border);
  border-radius: 6px;
  cursor: pointer;
  white-space: nowrap;
}
.pick:disabled {
  opacity: 0.5;
  cursor: default;
}
.pick:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: 1px;
}
.pick b {
  font-weight: 600;
  color: var(--k);
}
.ico {
  flex: none;
  width: 12px;
  height: 12px;
  color: var(--k);
}
.mpop {
  position: absolute;
  left: 10px;
  right: 10px;
  bottom: calc(100% - 4px);
  max-width: 320px;
  z-index: 4;
  display: grid;
  gap: 2px;
  margin: 0;
  padding: 6px;
  list-style: none;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border-strong);
  border-radius: 10px;
  box-shadow: var(--mw-shadow);
}
.mrow {
  display: grid;
  grid-template-columns: 14px auto;
  align-items: center;
  gap: 1px 8px;
  padding: 6px 8px;
  font-size: 12px;
  border: 1px solid transparent;
  border-radius: 6px;
  cursor: pointer;
}
.mrow .desc {
  grid-column: 2;
  font-size: 11px;
  color: var(--mw-muted);
}
.mrow b {
  font-weight: 600;
  color: var(--k);
}
.mrow:hover:not(.off) {
  background: var(--mw-hover);
}
.mrow.sel {
  border-color: var(--mw-accent);
  background: var(--mw-accent-soft);
}
.mrow.off {
  opacity: 0.5;
  cursor: default;
}
/* Phones: 44 px targets. */
@media (max-width: 700px), (pointer: coarse) {
  .pick {
    min-height: 44px;
    padding: 0 12px;
    font-size: 14px;
  }
  .ico {
    width: 14px;
    height: 14px;
  }
  .mpop {
    max-height: 60dvh;
    overflow-y: auto;
  }
  .mrow {
    min-height: 48px;
    padding: 8px 10px;
    font-size: 14px;
  }
  .mrow .desc {
    font-size: 12px;
  }
}
</style>
