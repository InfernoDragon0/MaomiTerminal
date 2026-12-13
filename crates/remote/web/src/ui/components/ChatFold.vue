<script setup lang="ts">
/**
 * One disclosure row of the Agent HQ chat timeline (mockup `agent-hq-chat-timeline` v5 grid): thinking, a tool
 * call, a "Used N tools" group, a compaction, a subagent thread, "Returned to". The caret sits on the content
 * edge (the header pulls back by its own padding), header text starts at `--ind`, and the body hangs off a 2px
 * guide line under the caret so nested text also starts at `--ind`.
 * Motion: the body slides open / closed (height + fade), the caret turns; a `live` header shimmers, a header
 * that just finished flashes once. All of it is off under reduced motion. The body is not rendered while closed.
 */
import { onBeforeUnmount, ref, watch } from "vue";

const props = withDefaults(
  defineProps<{
    open: boolean;
    /** thinking · tool · group · compact · sub · ret (header look; the slots style their own content). */
    variant?: string;
    /** Not clickable (an empty thinking block): no caret, no body. */
    disabled?: boolean;
    live?: boolean;
    title?: string;
  }>(),
  { variant: "", disabled: false, live: false, title: undefined },
);
const emit = defineEmits<{ "update:open": [open: boolean] }>();

const EASE = "cubic-bezier(.2,.8,.2,1)";
const calm = () => globalThis.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false;
let running: Animation | undefined;
/** The live call just finished: one flash. */
const flash = ref(false);
let flashTimer: ReturnType<typeof setTimeout> | undefined;
watch(
  () => props.live,
  (now, was) => {
    if (!was || now) return;
    flash.value = true;
    clearTimeout(flashTimer);
    flashTimer = setTimeout(() => (flash.value = false), 700);
  },
);
onBeforeUnmount(() => {
  running?.cancel();
  clearTimeout(flashTimer);
});

function slide(el: Element, on: boolean, done: () => void): void {
  const box = el as HTMLElement;
  if (calm() || typeof box.animate !== "function") {
    done();
    return;
  }
  const full = `${box.scrollHeight}px`;
  box.style.overflow = "hidden";
  running = box.animate(
    on
      ? [
          { height: "0px", opacity: 0 },
          { height: full, opacity: 1 },
        ]
      : [
          { height: full, opacity: 1 },
          { height: "0px", opacity: 0 },
        ],
    { duration: on ? 240 : 180, easing: EASE },
  );
  running.onfinish = running.oncancel = () => {
    box.style.overflow = "";
    running = undefined;
    done();
  };
}
</script>

<template>
  <div :class="['fold', variant, { open: open && !disabled, static: disabled, live, flash }]">
    <div v-if="disabled" class="hd" :title="props.title"><slot name="head" /></div>
    <button
      v-else
      type="button"
      class="hd"
      :title="props.title"
      :aria-expanded="open"
      @click="emit('update:open', !open)"
    >
      <slot name="head" />
    </button>
    <Transition
      :css="false"
      @enter="(el, done) => slide(el, true, done)"
      @leave="(el, done) => slide(el, false, done)"
    >
      <div v-if="open && !disabled" class="fb"><slot /></div>
    </Transition>
  </div>
</template>

<style scoped>
.fold {
  --ind: 18px;
  min-width: 0;
}
.hd {
  display: flex;
  align-items: center;
  gap: 8px;
  width: calc(100% + 8px);
  min-width: 0;
  margin-left: -8px;
  padding: 4px 8px;
  font: inherit;
  font-size: 12px;
  color: var(--mw-fg);
  text-align: left;
  cursor: pointer;
  background: none;
  border: 0;
  border-radius: var(--mw-radius-ctl);
  transition: background 0.15s;
}
.hd:hover {
  background: var(--mw-panel2);
}
.hd:focus-visible {
  outline: 2px solid var(--mw-focus);
  outline-offset: -2px;
}
.hd::before {
  content: "\25B8";
  flex: none;
  width: 10px;
  font-size: 11px;
  color: var(--mw-muted);
  text-align: center;
  transition: transform 0.22s cubic-bezier(0.2, 0.8, 0.2, 1);
}
.open > .hd::before {
  transform: rotate(90deg);
}
.fb {
  min-width: 0;
  margin: 2px 0 4px 4px;
  padding-left: calc(var(--ind) - 6px);
  border-left: 2px solid var(--mw-border);
}

/* thinking: muted italics; an empty block is a dot, not a caret */
.thinking > .hd {
  font-style: italic;
  color: var(--mw-muted);
}
.thinking > .fb {
  padding-top: 2px;
  padding-bottom: 2px;
  font-style: italic;
  color: var(--mw-muted);
}
.static > .hd {
  font-style: normal;
  cursor: default;
}
.static > .hd:hover {
  background: none;
}
.static > .hd::before {
  content: "\2022";
}
.group > .hd,
.ret > .hd {
  color: var(--mw-muted);
}
/* the running call: a slow shimmer; a call that just finished flashes once */
.live > .hd {
  background: linear-gradient(90deg, var(--mw-panel2) 30%, var(--mw-hover) 50%, var(--mw-panel2) 70%);
  background-size: 250% 100%;
  border: 1px solid var(--mw-border);
  animation: cf-shimmer 1.8s linear infinite;
}
@keyframes cf-shimmer {
  from {
    background-position: 100% 0;
  }
  to {
    background-position: -150% 0;
  }
}
.flash > .hd {
  animation: cf-flash 0.6s ease-out;
}
@keyframes cf-flash {
  from {
    background: var(--mw-hover);
  }
}
/* subagent thread header: a bordered card row; its body edge takes the model colour */
.sub > .hd {
  padding: 6px 8px;
  background: var(--mw-panel);
  border: 1px solid var(--mw-border-strong);
}
.sub > .hd:hover {
  background: var(--mw-panel2);
}
.sub > .fb {
  border-left-color: var(--mc, var(--mw-border));
}
/* compaction: a dashed band across the timeline, centred label */
.compact {
  display: flex;
  flex-direction: column;
  margin: 16px 0 4px;
  padding: 2px 0;
  border-top: 1px dashed var(--mw-border-strong);
  border-bottom: 1px dashed var(--mw-border-strong);
}
.compact > .hd {
  justify-content: center;
  width: 100%;
  margin-left: 0;
  color: var(--mw-muted);
}
.compact > .fb {
  margin: 4px 0;
  padding: 8px 12px;
  color: var(--mw-fg);
  background: var(--mw-panel2);
  border: 0;
  border-radius: var(--mw-radius-ctl);
}
@media (prefers-reduced-motion: reduce) {
  .hd,
  .hd::before {
    transition: none;
  }
  .live > .hd,
  .flash > .hd {
    animation: none;
  }
}
/* Phones: a 44 px tap row for each fold header. */
@media (max-width: 700px), (pointer: coarse) {
  .hd {
    min-height: 44px;
  }
}
</style>
