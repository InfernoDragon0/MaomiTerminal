<script setup lang="ts">
/**
 * The reply while it streams: finished lines as Markdown, the line being written as plain spans that fade in one
 * delta at a time. Markdown cannot render half a line safely (an open `**` or code fence would flicker), so the
 * current line joins the Markdown once its newline arrives.
 */
import { ref, watch, computed } from "vue";
import MarkdownText from "./MarkdownText.vue";
import { splitLiveText, type LiveChunk } from "../chatLiveText.js";

const props = defineProps<{ text: string }>();

const chunks = ref<LiveChunk[]>([]);
let seq = 0;
watch(
  () => props.text,
  (text, prev) => {
    // A new message (or a text that is not a continuation) starts over.
    if (!prev || !text.startsWith(prev)) {
      chunks.value = text ? [{ key: ++seq, start: 0, text }] : [];
      return;
    }
    if (text.length > prev.length)
      chunks.value.push({ key: ++seq, start: prev.length, text: text.slice(prev.length) });
    // Chunks wholly in finished lines are Markdown now: drop them so a long reply keeps a short list.
    const cut = text.lastIndexOf("\n") + 1;
    if (cut > 0 && chunks.value[0] && chunks.value[0].start + chunks.value[0].text.length <= cut)
      chunks.value = chunks.value.filter((c) => c.start + c.text.length > cut);
  },
  { immediate: true },
);

const parts = computed(() => splitLiveText(props.text, chunks.value));
</script>

<template>
  <div class="live-text">
    <MarkdownText v-if="parts.done" class="md" :source="parts.done" />
    <p v-if="parts.tail.length" class="tail">
      <span v-for="c in parts.tail" :key="c.key" class="fade">{{ c.text }}</span><slot />
    </p>
    <slot v-else />
  </div>
</template>

<style scoped>
.tail {
  margin: 0;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}
.fade {
  animation: fade-in 0.35s ease-out both;
}
@keyframes fade-in {
  from {
    opacity: 0;
  }
  to {
    opacity: 1;
  }
}
@media (prefers-reduced-motion: reduce) {
  .fade {
    animation: none;
  }
}
</style>
