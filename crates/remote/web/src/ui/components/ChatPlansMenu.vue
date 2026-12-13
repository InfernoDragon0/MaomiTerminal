<script setup lang="ts">
/**
 * Own (not from AgentSummary): the composer's "Where we left off" flag, like the desktop's. Lists the folder's open
 * board plans; a pick puts the "Continue plan" prompt in the message box.
 */
import { ref } from "vue";
import type { OpenPlan } from "@maomi/core";
import { errorText, useMaomi } from "../composables.js";

const props = defineProps<{ chatId: string; disabled?: boolean }>();
const emit = defineEmits<{ pick: [prompt: string] }>();

const m = useMaomi();
const open = ref(false);
const plans = ref<OpenPlan[] | null>(null);
const failed = ref("");

async function toggle(): Promise<void> {
  open.value = !open.value;
  if (!open.value) return;
  plans.value = null;
  failed.value = "";
  try {
    plans.value = await m.client.call("chatPlans", props.chatId);
  } catch (err) {
    failed.value = errorText(err);
  }
}

/** The same prompt as the desktop composer's plan flag. */
function prompt(p: OpenPlan): string {
  return `Continue plan "${p.title}" (${p.id}) on the Maomi board: open_plan {plan: "${p.id}"}, then frontier {plan} with your own agent limits, then claim {start: true} the card it ranks first.`;
}

function pick(p: OpenPlan): void {
  open.value = false;
  emit("pick", prompt(p));
}
</script>

<template>
  <button
    type="button"
    class="mw-btn flag"
    aria-label="Where we left off: continue a plan"
    :disabled="disabled"
    @click="toggle"
  >
    <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
      <path
        d="M4 22V4a1 1 0 0 1 .4-.8A6 6 0 0 1 8 2c3 0 5 2 7.33 2q2 0 3.67-.8a1 1 0 0 1 1.4.9v8.6a1 1 0 0 1-.4.8 6 6 0 0 1-3.6 1.2c-2.33 0-4.33-2-7.33-2-1.6 0-2.75.4-3.6 1.2"
        fill="none"
        stroke="currentColor"
        stroke-width="2"
        stroke-linecap="round"
        stroke-linejoin="round"
      />
    </svg>
  </button>
  <div v-if="open" class="scrim" @click.self="open = false">
    <div class="sheet" role="dialog" aria-label="Where we left off">
      <p class="sect">Where we left off</p>
      <p v-if="failed" class="mw-note err">{{ failed }}</p>
      <p v-else-if="!plans" class="mw-note">Loading…</p>
      <p v-else-if="!plans.length" class="mw-note">No open plans on this folder's board.</p>
      <button v-for="p in plans ?? []" :key="p.id" type="button" class="row" @click="pick(p)">
        <span class="t">{{ p.title }}</span>
        <span class="pct">{{ Math.round(p.progress) }}%</span>
      </button>
    </div>
  </div>
</template>

<style scoped>
.flag {
  min-width: 44px;
  min-height: 44px;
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
  max-height: 70dvh;
  overflow-y: auto;
  padding: 10px 10px max(14px, env(safe-area-inset-bottom));
  background: var(--mw-panel);
  border-top: 1px solid var(--mw-border-strong);
  border-radius: 14px 14px 0 0;
  box-shadow: var(--mw-shadow);
}
.sect {
  margin: 4px 8px 6px;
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
  font-weight: 600;
  text-align: left;
}
.row:active {
  background: var(--mw-hover, var(--mw-panel2));
}
.t {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.pct {
  flex: none;
  font-size: 12px;
  font-weight: 400;
  color: var(--mw-muted);
}
.mw-note {
  margin: 6px 10px;
}
.err {
  color: var(--mw-error);
}
</style>
