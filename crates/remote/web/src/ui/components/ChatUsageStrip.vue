<script setup lang="ts">
/**
 * The chat panel's usage strip (card m-mwwxaoaf6y6d; mockup `chat-panel` v16). Folded: one line of window
 * percentages, the context fill and the prompt cache timer (◷). Open: a bar per window with its reset time, the
 * context and cache bars, and the session's tokens, cache share and estimated cost. View data: `chatUsage.ts`.
 */
import { formatPercent, formatTokens, formatUsd } from "@maomi/core";
import { ref } from "vue";
import type { CacheTimer, ContextRow, SessionTotals, UsageRow } from "../chatUsage.js";

defineProps<{
  rows: UsageRow[];
  context: ContextRow | null;
  cache: CacheTimer | null;
  totals: SessionTotals | null;
}>();

const open = ref(false);
defineExpose({
  /** Opens the strip (the `/usage` command). */
  show: () => void (open.value = true),
});
const width = (v: number | null) => `${Math.max(0, Math.min(100, v ?? 0))}%`;
</script>

<template>
  <div :class="['usage', { open }]">
    <button type="button" class="u-line" :aria-expanded="open" aria-label="Usage" @click="open = !open">
      <span v-for="r in rows.filter((x) => x.folded)" :key="r.id" :title="`${r.label} ${r.resets}`.trim()"
        >{{ r.short }} <b :class="`lv-${r.level}`">{{ formatPercent(r.percent) }}</b></span
      >
      <span v-if="context" class="ctx" :title="`Context window used: ${context.text}`"
        >ctx
        <span :class="['bar', 'mini', `lv-${context.level}`]" aria-hidden="true"
          ><i :style="{ width: width(context.percent) }"></i></span
        ><b :class="`lv-${context.level}`">{{ formatPercent(context.percent) }}</b></span
      >
      <span class="sp"></span>
      <span v-if="cache" class="cache-pill" :title="cache.title"
        ><span aria-hidden="true">◷</span> <b :class="`lv-${cache.level}`">{{ cache.label }}</b></span
      >
      <span aria-hidden="true">{{ open ? "▴" : "▾" }}</span>
    </button>
    <div v-if="open" class="u-body">
      <p v-if="!rows.length && !context && !cache" class="mw-note">
        No usage yet: it shows after Claude's first reply.
      </p>
      <div v-for="r in rows" :key="r.id" class="bar-row">
        <span>{{ r.label }}</span>
        <span
          :class="['bar', `lv-${r.level}`]"
          role="meter"
          :aria-valuenow="r.percent ?? undefined"
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-label="r.label"
          ><i :style="{ width: width(r.percent) }"></i
        ></span>
        <span class="rs">{{ r.resets || formatPercent(r.percent) }}</span>
      </div>
      <div v-if="context" class="bar-row">
        <span>Context</span>
        <span
          :class="['bar', `lv-${context.level}`]"
          role="meter"
          :aria-valuenow="context.percent"
          aria-valuemin="0"
          aria-valuemax="100"
          aria-label="Context"
          ><i :style="{ width: width(context.percent) }"></i
        ></span>
        <span class="rs">{{ context.text }}</span>
      </div>
      <div v-if="cache" class="bar-row" :title="cache.title">
        <span>Prompt cache</span>
        <span :class="['bar', 'cache', `lv-${cache.level}`]"
          ><i :style="{ width: width(cache.fraction * 100) }"></i
        ></span>
        <span class="rs">{{ cache.detail }}</span>
      </div>
      <div v-if="totals" class="u-foot">
        <span
          >This session <b>{{ formatTokens(totals.tokens) }}</b> tokens</span
        >
        <span v-if="totals.cachePercent !== null"
          >cache <b>{{ totals.cachePercent }}%</b></span
        >
        <span title="An estimate, not a bill"
          >est. <b>{{ formatUsd(totals.costUsd) }}</b></span
        >
      </div>
    </div>
  </div>
</template>

<style scoped>
.usage {
  flex: none;
  border-top: 1px solid var(--mw-border);
  background: var(--mw-panel2);
}
.u-line {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  padding: 6px 10px;
  font: inherit;
  font-size: 11.5px;
  color: var(--mw-muted);
  background: none;
  border: 0;
  cursor: pointer;
  text-align: left;
}
.u-line:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: -2px;
}
.u-line b,
.cache-pill b {
  font-weight: 700;
}
.sp {
  flex: 1;
}
.cache-pill {
  white-space: nowrap;
}
/* Fixed semantic colours; the cache timer's orange step mixes warn and error. */
.lv-ok {
  color: var(--mw-ok);
}
.lv-warn {
  color: var(--mw-warn);
}
.lv-hot {
  color: color-mix(in srgb, var(--mw-warn) 50%, var(--mw-error));
}
.lv-err {
  color: var(--mw-error);
}
.u-body {
  display: grid;
  gap: 7px;
  padding: 2px 10px 10px;
}
.bar-row {
  display: grid;
  grid-template-columns: 84px minmax(0, 1fr) auto;
  align-items: center;
  gap: 8px;
  font-size: 11.5px;
  color: var(--mw-fg);
}
.rs {
  color: var(--mw-muted);
  text-align: right;
  white-space: nowrap;
}
.bar {
  height: 6px;
  border-radius: 3px;
  background: var(--mw-border);
  overflow: hidden;
}
.bar > i {
  display: block;
  height: 100%;
  border-radius: 3px;
  background: var(--mw-ok);
}
.bar.lv-warn > i {
  background: var(--mw-warn);
}
.bar.lv-hot > i {
  background: color-mix(in srgb, var(--mw-warn) 50%, var(--mw-error));
}
.bar.lv-err > i {
  background: var(--mw-error);
}
/* The folded line's context bar: short and thin, between "ctx" and the percent. */
.ctx {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  white-space: nowrap;
}
.bar.mini {
  display: inline-block;
  width: 36px;
  height: 4px;
  border-radius: 2px;
}
.bar.mini > i {
  border-radius: 2px;
  transition: width 0.4s ease-out;
}
/* The cache bar drains as the minutes pass. */
.bar.cache > i {
  transition: width 0.6s linear;
}
.u-foot {
  display: flex;
  flex-wrap: wrap;
  gap: 12px;
  font-size: 11.5px;
  color: var(--mw-muted);
}
.u-foot b {
  color: var(--mw-fg);
  font-weight: 600;
}
@media (prefers-reduced-motion: reduce) {
  .bar.mini > i,
  .bar.cache > i {
    transition: none;
  }
}
/* Hidden while the keyboard is up (`mw-kb`, see remote/viewport.ts) so the transcript keeps some room. */
html.mw-kb .usage {
  display: none;
}
/* Phones: a 44 px tap row. */
@media (max-width: 700px), (pointer: coarse) {
  .u-line {
    min-height: 44px;
    padding-bottom: max(6px, env(safe-area-inset-bottom));
    font-size: 12.5px;
  }
}
</style>
