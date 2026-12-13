<script setup lang="ts">
/**
 * The preview of an image file Claude named in its reply (`.maomi/browse/shot.png`), drawn under the path's link in
 * the chat panel (like MaomiTerminal shows image paths). The host reads the file only inside the workspace, Claude's
 * folders and Maomi's; nothing shows when it cannot. A click opens the file in an editor tab.
 */
import type { ChatImage } from "@maomi/core";
import { ref, watch } from "vue";
import { linkTarget, useChatLinks } from "../chatLinks.js";
import ChatShots from "./ChatShots.vue";

const props = defineProps<{ path: string }>();
const links = useChatLinks();
const image = ref<ChatImage | null>(null);

watch(
  () => props.path,
  async (p) => {
    image.value = null;
    const img = (await links?.readImage?.(p)) ?? null;
    if (props.path === p) image.value = img;
  },
  { immediate: true },
);

function open(): void {
  const t = links ? linkTarget(props.path, links.cwd()) : null;
  if (t?.kind === "file") links?.open(t);
}
</script>

<template>
  <span v-if="image" class="path-shot"><ChatShots :images="[image]" :open="open" /></span>
</template>

<style scoped>
/* A block under the link, though it sits inside a paragraph's inline content. */
.path-shot {
  display: block;
}
.path-shot :deep(.shots) {
  margin-left: 0;
}
</style>
