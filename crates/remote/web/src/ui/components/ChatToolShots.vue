<script setup lang="ts">
/**
 * The images of one tool call's result, in the chat panel only: from the live event, else read from the transcript
 * (after a reload or a resume). Drawn under the tool row, and under a closed "Worked" / "Used N tools" group so a
 * screenshot stays in view. A click opens the picture in an editor tab: the file itself when the tool read one.
 */
import type { ChatImage, ChatResultImage, TranscriptToolEntry } from "@maomi/core";
import { computed, ref, watch } from "vue";
import { linkTarget, useChatLinks } from "../chatLinks.js";
import { useChatImages } from "../chatSession.js";
import { useBlockLoader } from "../transcriptPages.js";
import ChatShots from "./ChatShots.vue";

const props = defineProps<{ entry: TranscriptToolEntry }>();

const images = useChatImages();
const links = useChatLinks();
const load = useBlockLoader();
const stored = ref<ChatResultImage[] | null>(null);

watch(
  () => [images !== null, props.entry.result?.images?.length ?? 0, props.entry.result?.ref] as const,
  async ([inChat, count, ref]) => {
    if (!inChat || !count || !ref || stored.value || images?.(props.entry.id)?.length) return;
    const b = await load(ref);
    if (b.ok && b.images?.length) stored.value = b.images as ChatResultImage[];
  },
  { immediate: true },
);

const shots = computed(() => {
  const live = images?.(props.entry.id);
  return live?.length ? live : (stored.value ?? undefined);
});

const readFile = computed(() => {
  const p = props.entry.name === "Read" ? props.entry.path : undefined;
  const t = p && links ? linkTarget(p, links.cwd()) : null;
  return t?.kind === "file" ? t : null;
});
function openShot(i: number): void {
  const img = shots.value?.[i];
  if (readFile.value) links?.open(readFile.value);
  else if (img && "data" in img) links?.openImage?.(img as ChatImage);
}
</script>

<template>
  <ChatShots v-if="shots?.length" :images="shots" :open="links?.openImage ? openShot : undefined" />
</template>
