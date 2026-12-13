<script setup lang="ts">
/**
 * The icon of a chat permission mode, shared by the mode dropdown and the progress line: Ask a star, Auto edit a
 * pencil, Plan a page, Auto three sparkles. Colour comes from `currentColor`.
 */
import type { ChatMode } from "@maomi/core";

defineProps<{ mode: ChatMode }>();
</script>

<template>
  <svg v-if="mode === 'acceptEdits'" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
    <path d="M11.3 1.3a1 1 0 0 1 1.4 0l2 2a1 1 0 0 1 0 1.4L6 13.4 2 14l.6-4z" />
  </svg>
  <svg v-else-if="mode === 'plan'" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
    <path d="M3 1h7l3 3v11H3zm6.5 1v2.5H12M5 7h6v1H5zm0 2.5h6v1H5zm0 2.5h4v1H5z" fill-rule="evenodd" />
  </svg>
  <svg v-else-if="mode === 'auto'" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
    <path d="M6 1l1.2 3.6L11 6 7.2 7.3 6 11 4.8 7.3 1 6l3.8-1.4z" />
    <path d="M12 8.5l.8 2.1 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z" />
    <path d="M12.5 1l.5 1.4 1.4.5-1.4.5-.5 1.4-.5-1.4-1.4-.5 1.4-.5z" />
  </svg>
  <svg v-else viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
    <path d="M8 0l1.8 5.2L15 7l-5.2 1.8L8 14l-1.8-5.2L1 7l5.2-1.8z" />
  </svg>
</template>
