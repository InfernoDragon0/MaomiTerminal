<script setup lang="ts">
/**
 * Images a tool result carried (a Read of a picture, a screenshot, a browse shot), printed under the tool row in the
 * chat panel (mockup chat-panel `.shot`). A click opens it in an editor tab when the chat can (`open`), else toggles
 * the full size. An image too large to forward shows its size only. Shown from `data:` URLs (the webview CSP allows
 * `img-src data:`); kept in memory, written to disk only when the user opens one (Maomi's image cache).
 */
import type { ChatResultImage } from "@maomi/core";
import { ref } from "vue";
import { formatBytes } from "../chatTimeline.js";

const props = defineProps<{ images: ChatResultImage[]; open?: (index: number) => void }>();
const big = ref(new Set<number>());

function click(i: number): void {
  if (props.open) props.open(i);
  else toggle(i);
}
function toggle(i: number): void {
  const next = new Set(big.value);
  if (next.has(i)) next.delete(i);
  else next.add(i);
  big.value = next;
}
</script>

<template>
  <div class="shots">
    <template v-for="(img, i) in images" :key="i">
      <button
        v-if="'data' in img"
        type="button"
        :class="['shot', { big: big.has(i), opens: !!open }]"
        :title="open ? 'Open in an editor tab' : big.has(i) ? 'Click to shrink' : 'Click to show full size'"
        :aria-expanded="open ? undefined : big.has(i)"
        @click="click(i)"
      >
        <img :src="`data:${img.mediaType};base64,${img.data}`" alt="Image from the tool result" />
      </button>
      <span v-else class="mw-note"
        >Image ({{ img.mediaType }}, {{ formatBytes(img.omittedBytes) }}) too large to show here.</span
      >
    </template>
  </div>
</template>

<style scoped>
.shots {
  display: grid;
  gap: 6px;
  margin: 4px 0 6px 18px;
}
.shot {
  display: block;
  max-width: 100%;
  padding: 0;
  overflow: hidden;
  cursor: zoom-in;
  background: var(--mw-bg);
  border: 1px solid var(--mw-border-strong);
  border-radius: 8px;
}
.shot img {
  display: block;
  max-width: 100%;
  max-height: 220px;
  object-fit: contain;
}
.shot.big {
  cursor: zoom-out;
}
.shot.opens {
  cursor: pointer;
}
.shot.opens:hover {
  border-color: var(--mw-accent);
}
.shot.big img {
  max-height: none;
}
.shot:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: 2px;
}
</style>
