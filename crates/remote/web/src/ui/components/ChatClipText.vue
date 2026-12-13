<script setup lang="ts">
/**
 * A tool input / output box section of the chat timeline: the text clipped to ~6 lines behind a fade, and
 * "Show more · 48 KB" grows it to full height (a max-height transition, off under reduced motion).
 * `cut`: the host clipped the block (64 KiB), said under the button.
 */
import { computed, nextTick, ref, watch } from "vue";
import { formatBytes, needsClip } from "../chatTimeline.js";

const props = withDefaults(defineProps<{ text: string; bytes?: number; cut?: boolean }>(), {
  bytes: 0,
  cut: false,
});

const pre = ref<HTMLElement | null>(null);
const grown = ref(false);
const height = ref<string | undefined>(undefined);
const clipped = computed(() => needsClip(props.text));

watch(
  () => props.text,
  () => {
    grown.value = false;
    height.value = undefined;
  },
);

async function toggle(): Promise<void> {
  grown.value = !grown.value;
  await nextTick();
  height.value = grown.value && pre.value ? `${pre.value.scrollHeight}px` : undefined;
}
</script>

<template>
  <pre
    ref="pre"
    :class="['ct', { clip: clipped, grown }]"
    :style="height ? { maxHeight: height } : undefined"
    >{{ text }}</pre>
  <div v-if="clipped || cut" class="more">
    <button v-if="clipped" type="button" class="mw-btn" @click="toggle">
      {{ grown ? "Show less" : `Show more${bytes ? ` · ${formatBytes(bytes)}` : ""}` }}
    </button>
    <span v-if="cut">Cut at {{ formatBytes(64 * 1024) }}; the rest is in the session's own window</span>
  </div>
</template>

<style scoped>
.ct {
  margin: 0;
  padding: 8px 10px;
  font-family: var(--mw-font-mono);
  font-size: 11.5px;
  line-height: 1.5;
  color: var(--mw-fg);
  white-space: pre-wrap;
  word-break: break-all;
  user-select: text;
}
.ct.clip {
  position: relative;
  max-height: 96px;
  overflow: hidden;
  transition: max-height 0.35s cubic-bezier(0.2, 0.8, 0.2, 1);
}
.ct.clip::after {
  content: "";
  position: absolute;
  inset: auto 0 0 0;
  height: 36px;
  background: linear-gradient(transparent, var(--mw-panel));
  transition: opacity 0.25s;
}
.ct.clip.grown::after {
  opacity: 0;
}
.more {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 5px 10px;
  font-size: 11.5px;
  color: var(--mw-muted);
  border-top: 1px solid var(--mw-border);
}
@media (prefers-reduced-motion: reduce) {
  .ct.clip,
  .ct.clip::after {
    transition: none;
  }
}
</style>
