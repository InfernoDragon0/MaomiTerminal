<script setup lang="ts">
/**
 * The images the user attached to a message, in the chat panel only (Agent HQ keeps its size chips): read from the
 * transcript once the message is on screen. A click opens the picture in an editor tab.
 */
import type { ChatImage, ChatResultImage, TranscriptUserEntry } from "@maomi/core";
import { ref, watch } from "vue";
import { useChatLinks } from "../chatLinks.js";
import { useChatImages } from "../chatSession.js";
import { useBlockLoader } from "../transcriptPages.js";
import ChatShots from "./ChatShots.vue";

const props = defineProps<{ entry: TranscriptUserEntry }>();
const inChat = useChatImages() !== null;
const links = useChatLinks();
const load = useBlockLoader();
const shots = ref<ChatResultImage[] | null>(null);

watch(
  () => [props.entry.images?.length ?? 0, props.entry.ref] as const,
  async ([count, ref]) => {
    if (!inChat || !count || !ref || shots.value) return;
    const b = await load(ref);
    if (b.ok && b.images?.length) shots.value = b.images as ChatResultImage[];
  },
  { immediate: true },
);

function openShot(i: number): void {
  const img = shots.value?.[i];
  if (img && "data" in img) links?.openImage?.(img as ChatImage);
}
</script>

<template>
  <ChatShots v-if="shots?.length" class="you-shots" :images="shots" :open="links?.openImage ? openShot : undefined" />
</template>

<style scoped>
.you-shots {
  margin: 6px 0 0;
  justify-items: end;
}
</style>
