<script setup lang="ts">
/**
 * Own (not from AgentSummary): the composer's "Where we left off" flag, like the desktop's. Lists the folder's open
 * board plans; a pick puts the "Continue plan" prompt in the message box. The chevron opens a plan's cards by column,
 * like the Workbench rail's tree.
 */
import { reactive, ref } from "vue";
import type { OpenColumn, OpenPlan } from "@maomi/core";
import { errorText, useMaomi } from "../composables.js";

const props = defineProps<{ chatId: string; disabled?: boolean }>();
const emit = defineEmits<{ pick: [prompt: string] }>();

const m = useMaomi();
const open = ref(false);
const plans = ref<OpenPlan[] | null>(null);
const failed = ref("");
/** Expanded rows: a plan id, or `planId|column` for a column section. */
const expanded = reactive(new Set<string>());

function colKey(p: OpenPlan, column: string): string {
  return `${p.id}|${column}`;
}

/** Done starts closed and the other columns open; a tap flips the default. */
function colOpen(p: OpenPlan, column: string): boolean {
  return expanded.has(colKey(p, column)) !== (column === "done");
}

function flip(key: string): void {
  if (!expanded.delete(key)) expanded.add(key);
}

/** Columns whose next page is loading, by `colKey`; a failed load shows its error there. */
const loading = reactive(new Set<string>());
const moreFailed = reactive(new Map<string, string>());

async function more(p: OpenPlan, c: OpenColumn): Promise<void> {
  const key = colKey(p, c.column);
  if (loading.has(key)) return;
  loading.add(key);
  moreFailed.delete(key);
  try {
    const next = await m.client.call("chatPlanCards", props.chatId, p.id, c.column, c.cards.length);
    // An empty page means the board shrank since `chatPlans`; stop offering more.
    if (next.length) c.cards.push(...next);
    else c.total = c.cards.length;
  } catch (err) {
    moreFailed.set(key, errorText(err));
  } finally {
    loading.delete(key);
  }
}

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
      <template v-for="p in plans ?? []" :key="p.id">
        <div class="row">
          <button
            type="button"
            class="chev"
            :class="{ on: expanded.has(p.id) }"
            :aria-label="expanded.has(p.id) ? 'Hide cards' : 'Show cards'"
            :aria-expanded="expanded.has(p.id)"
            :disabled="!p.columns.length"
            @click="flip(p.id)"
          >
            <svg viewBox="0 0 24 24" width="14" height="14" aria-hidden="true">
              <path d="m9 6 6 6-6 6" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" />
            </svg>
          </button>
          <button type="button" class="pick" @click="pick(p)">
            <span class="t">{{ p.title }}</span>
            <span class="pct">{{ p.percent }}%</span>
          </button>
        </div>
        <div v-if="expanded.has(p.id)" class="tree">
          <template v-for="c in p.columns" :key="c.column">
            <button
              type="button"
              class="col"
              :aria-expanded="colOpen(p, c.column)"
              @click="flip(colKey(p, c.column))"
            >
              <svg
                class="chev-s"
                :class="{ on: colOpen(p, c.column) }"
                viewBox="0 0 24 24"
                width="12"
                height="12"
                aria-hidden="true"
              >
                <path d="m9 6 6 6-6 6" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" />
              </svg>
              <span class="dot round" :class="`c-${c.column}`" />
              <span class="t">{{ c.label }}</span>
              <span class="n">{{ c.total }}</span>
            </button>
            <template v-if="colOpen(p, c.column)">
              <div v-for="(card, i) in c.cards" :key="i" class="card" :class="{ done: c.column === 'done' }">
                <span class="dot" :class="`c-${c.column}`" />
                <span class="t">{{ card }}</span>
              </div>
              <p v-if="moreFailed.has(colKey(p, c.column))" class="mw-note err card">
                {{ moreFailed.get(colKey(p, c.column)) }}
              </p>
              <button
                v-if="c.cards.length < c.total"
                type="button"
                class="more"
                :disabled="loading.has(colKey(p, c.column))"
                @click="more(p, c)"
              >
                {{ loading.has(colKey(p, c.column)) ? "Loading…" : `Show more (${c.total - c.cards.length})` }}
              </button>
            </template>
          </template>
        </div>
      </template>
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
}
.chev,
.pick,
.col {
  border: none;
  background: none;
  color: var(--mw-fg);
  text-align: left;
}
.chev {
  flex: none;
  display: grid;
  place-items: center;
  width: 36px;
  min-height: 44px;
  border-radius: 10px;
  color: var(--mw-muted);
}
.chev:disabled {
  opacity: 0.3;
}
.chev svg,
.chev-s {
  flex: none;
  transition: transform 0.12s;
}
.chev.on svg,
.chev-s.on {
  transform: rotate(90deg);
}
.pick {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 10px;
  min-height: 44px;
  padding: 0 10px 0 2px;
  border-radius: 10px;
  font-size: 15px;
  font-weight: 600;
}
.pick:active,
.chev:active,
.col:active {
  background: var(--mw-hover, var(--mw-panel2));
}
.tree {
  margin: 0 0 6px 24px;
}
.col {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  min-height: 36px;
  padding: 0 10px;
  border-radius: 8px;
  font-size: 13px;
  color: var(--mw-muted);
}
.card {
  display: flex;
  align-items: center;
  gap: 8px;
  min-height: 30px;
  padding: 0 10px 0 40px;
  font-size: 13px;
}
.card.done {
  color: var(--mw-muted);
}
.more {
  min-height: 36px;
  margin-left: 30px;
  padding: 0 10px;
  border: none;
  border-radius: 8px;
  background: none;
  color: var(--mw-accent);
  font-size: 13px;
  font-weight: 600;
}
.more:active {
  background: var(--mw-hover, var(--mw-panel2));
}
.more:disabled {
  color: var(--mw-muted);
}
.n {
  flex: none;
  font-size: 11px;
}
.dot {
  flex: none;
  width: 8px;
  height: 8px;
  border-radius: 2px;
  background: var(--mw-col-backlog, var(--mw-muted));
}
.dot.round {
  border-radius: 50%;
}
.dot.c-in-progress {
  background: var(--mw-col-progress);
}
.dot.c-review {
  background: var(--mw-col-review);
}
.dot.c-blocked {
  background: var(--mw-col-blocked);
}
.dot.c-done {
  background: var(--mw-col-done);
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
