<script setup lang="ts">
/**
 * The composer's model + effort picker (card m-mwwxaoaf7jqd; mockup `chat-panel` v16 `.mpop`): the models the
 * account offers (the SDK's `supportedModels()`), each with its weekly use when the plan has a per-model window
 * (Fable), and the picked model's effort levels. Changes apply to the running chat at once.
 */
import type { ChatEffort, ChatModelInfo } from "@maomi/core";
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { currentModel, modelTone, modelUse, pickerLabel } from "../chatControls.js";
import type { UsageRow } from "../chatUsage.js";

const props = defineProps<{
  models: ChatModelInfo[] | null;
  model: string;
  effort: ChatEffort | null;
  /** The effort saved in Claude Code, shown for the default model when none is picked here. */
  defaultEffort?: ChatEffort | null;
  rows: UsageRow[];
  disabled?: boolean;
  /** A conversation runs: a change starts the prompt cache over. */
  started?: boolean;
}>();
const emit = defineEmits<{ open: []; pick: [change: { model?: string; effort?: ChatEffort }] }>();

const open = ref(false);
const root = ref<HTMLElement | null>(null);
const list = ref<HTMLElement | null>(null);
// The picked model shows when the list opens or arrives (it may sit below the scroll).
watch(
  [open, () => props.models],
  () => void nextTick(() => list.value?.querySelector(".sel")?.scrollIntoView({ block: "nearest" })),
);
const label = computed(() => pickerLabel(props.models, props.model, props.effort, props.defaultEffort ?? null));
const labelName = computed(() => label.value.split(" · ")[0]);
// The effort the button shows: the picked one, or for the default model the saved one.
const labelEffort = computed(() => label.value.split(" · ")[1] ?? "");
const current = computed(
  () => currentModel(props.models, props.model) ?? props.models?.find((m) => m.value === "default"),
);
const tone = computed(() => (current.value ? modelTone(current.value) : "other"));

function toggle(): void {
  open.value = !open.value;
  if (open.value) emit("open");
}
defineExpose({
  /** Opens the picker (the `/model` command). */
  show: () => {
    if (!open.value) toggle();
  },
});
function pickModel(m: ChatModelInfo): void {
  // An effort the new model lacks falls back to the model's default.
  const keep = props.effort && m.efforts.includes(props.effort);
  emit(
    "pick",
    keep || !props.effort
      ? { model: m.value }
      : { model: m.value, effort: m.efforts.includes("high") ? "high" : m.efforts[0] },
  );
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
  <span ref="root" class="mp">
    <button
      type="button"
      class="pick"
      aria-haspopup="dialog"
      :aria-expanded="open"
      :disabled="disabled"
      title="Model and effort"
      @click="toggle"
    >
      <b :class="`mc-${tone}`">{{ labelName }}</b
      ><template v-if="labelEffort"> · {{ labelEffort }}</template> ▾
    </button>
    <div v-if="open" class="mpop" role="dialog" aria-label="Model and effort">
      <div class="sect">Model</div>
      <p v-if="!models" class="mw-note">Loading the models your account offers…</p>
      <div v-if="models?.length" ref="list" class="mlist">
        <button
          v-for="m in models"
          :key="m.value"
          type="button"
          :class="['mrow', { sel: current?.value === m.value }]"
          :aria-pressed="current?.value === m.value"
          @click="pickModel(m)"
        >
          <b :class="`mc-${modelTone(m)}`">{{ m.displayName }}</b>
          <span :class="['use', modelUse(rows, m) && `lv-${modelUse(rows, m)!.level}`]">{{
            modelUse(rows, m) ? `${Math.round(modelUse(rows, m)!.percent ?? 0)}% this week` : ""
          }}</span>
          <span class="desc">{{ m.description }}</span>
        </button>
      </div>
      <template v-if="current?.efforts.length">
        <div class="sect">Effort</div>
        <div class="seg" role="group" aria-label="Effort">
          <button
            v-for="e in current.efforts"
            :key="e"
            type="button"
            :class="{ on: labelEffort === e }"
            :aria-pressed="labelEffort === e"
            @click="emit('pick', { effort: e })"
          >
            {{ e }}
          </button>
        </div>
      </template>
      <span v-if="started" class="hint warn"
        >Changing the model or effort mid-chat starts the prompt cache over: the next message re-reads the
        whole conversation at full price.</span
      >
      <span v-else class="hint">Lists the models and effort levels your account offers.</span>
    </div>
  </span>
</template>

<style scoped>
.mp {
  display: inline-flex;
}
.pick {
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
.pick:focus-visible,
.mrow:focus-visible,
.seg button:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: 1px;
}
.pick b,
.mrow b {
  font-weight: 600;
}
.mc-fable {
  color: var(--mw-model-fable);
}
.mc-opus {
  color: var(--mw-model-opus);
}
.mc-sonnet {
  color: var(--mw-model-sonnet);
}
.mc-haiku {
  color: var(--mw-model-haiku);
}
/* Raised over the composer (mockup v16): an accent-washed card above the picker row. */
.mpop {
  position: absolute;
  left: 10px;
  right: 10px;
  bottom: calc(100% - 4px);
  max-width: 320px;
  display: grid;
  gap: 6px;
  padding: 8px;
  background: linear-gradient(
    180deg,
    color-mix(in srgb, var(--mw-accent) 16%, var(--mw-panel2)),
    var(--mw-panel2) 40%
  );
  border: 1.5px solid var(--mw-accent);
  border-radius: 10px;
  box-shadow:
    var(--mw-shadow),
    0 0 0 3px color-mix(in srgb, var(--mw-accent) 14%, transparent);
  z-index: 4;
}
.mpop p {
  margin: 0;
}
.sect {
  font-size: 11px;
  font-weight: 600;
  color: var(--mw-muted);
  text-transform: uppercase;
  letter-spacing: 0.04em;
}
/* A long account list (a dozen models and more) scrolls in a short box instead of growing the popup. */
.mlist {
  display: grid;
  gap: 2px;
  max-height: min(232px, 40dvh);
  overflow-y: auto;
  overscroll-behavior: contain;
}
.mrow {
  display: grid;
  grid-template-columns: 1fr auto;
  gap: 2px 8px;
  padding: 6px 8px;
  font: inherit;
  font-size: 12px;
  text-align: left;
  color: var(--mw-fg);
  background: none;
  border: 1px solid transparent;
  border-radius: 6px;
  cursor: pointer;
}
.mrow:hover {
  background: var(--mw-hover);
}
.mrow.sel {
  border-color: var(--mw-accent);
  background: var(--mw-accent-soft);
}
.use,
.desc {
  font-size: 11px;
  color: var(--mw-muted);
}
.use {
  text-align: right;
}
.lv-ok {
  color: var(--mw-ok);
}
.lv-warn {
  color: var(--mw-warn);
}
.lv-err {
  color: var(--mw-error);
}
.seg {
  display: flex;
  border: 1px solid var(--mw-border-strong);
  border-radius: 6px;
  overflow: hidden;
}
.seg button {
  flex: 1;
  padding: 3px 4px;
  font: inherit;
  font-size: 11.5px;
  color: var(--mw-fg);
  background: none;
  border: 0;
  cursor: pointer;
}
.seg button + button {
  border-left: 1px solid var(--mw-border);
}
.seg button.on {
  color: var(--mw-fg-emph);
  font-weight: 600;
  background: var(--mw-accent-soft);
}
.hint.warn {
  color: var(--mw-warn);
}
.hint {
  font-size: 11px;
  color: var(--mw-muted);
}
/* Phones: 44 px targets. */
@media (max-width: 700px), (pointer: coarse) {
  .pick {
    min-height: 44px;
    padding: 0 12px;
    font-size: 14px;
  }
  .mpop {
    max-height: 70dvh;
    overflow-y: auto;
  }
  .mlist {
    max-height: min(280px, 40dvh);
  }
  .mrow {
    min-height: 48px;
    padding: 8px 10px;
    font-size: 14px;
  }
  .use,
  .desc,
  .hint {
    font-size: 12px;
  }
  .seg button {
    min-height: 44px;
    font-size: 14px;
  }
}
</style>
