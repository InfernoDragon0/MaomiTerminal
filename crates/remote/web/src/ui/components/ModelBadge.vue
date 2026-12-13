<script setup lang="ts">
/**
 * Model pill tinted in the family hue (Fable plum, Opus sapphire, Sonnet emerald, Haiku copper), no border.
 * Shows the short name with its version (`opus-5-5`, `gpt-5-codex`); the full id is in the tooltip. OpenAI models
 * (gpt-*, o-series, *codex*) take the Codex hue (`--mw-agent-codex`), anything else the neutral track.
 */
import { modelFamily, shortModelName } from "@maomi/core";
import { computed } from "vue";
import { clip } from "../view.js";

const props = withDefaults(defineProps<{ model?: string; label?: string }>(), {
  model: "",
  label: "",
});
const family = computed(() => {
  const f = modelFamily(props.model);
  return f === "other" && /gpt|codex|^o\d/i.test(props.model) ? "codex" : f;
});
const text = computed(() => clip(props.label || shortModelName(props.model) || "unknown", 48));
</script>

<template>
  <span :class="['badge', `badge--${family}`]" :title="model || undefined">{{ text }}</span>
</template>

<style scoped>
/* One v2 badge everywhere: the family hue as text on its own soft wash, no border. */
.badge {
  display: inline-block;
  max-width: 100%;
  padding: 1px 8px;
  overflow: hidden;
  font-size: 11px;
  font-weight: 550;
  line-height: 16px;
  white-space: nowrap;
  text-overflow: ellipsis;
  vertical-align: middle;
  color: color-mix(in srgb, var(--hue) 70%, var(--mw-fg-emph));
  background: color-mix(in srgb, var(--hue) 12%, transparent);
  border-radius: var(--mw-radius-pill);
  --hue: var(--mw-model-other);
}
.badge--fable {
  --hue: var(--mw-model-fable);
}
.badge--opus {
  --hue: var(--mw-model-opus);
}
.badge--sonnet {
  --hue: var(--mw-model-sonnet);
}
.badge--haiku {
  --hue: var(--mw-model-haiku);
}
.badge--codex {
  --hue: var(--mw-agent-codex);
}
/* Neutral models keep the plain text colour on the track. */
.badge--other {
  color: var(--mw-fg);
  background: var(--mw-track);
}
</style>
