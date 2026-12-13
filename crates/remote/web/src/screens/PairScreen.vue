<script setup lang="ts">
/**
 * Pairing page: shown when `/api/session` says this browser is not paired. A 6-digit code (prefilled from the
 * QR's `#pair=` fragment) and a device name go to `/api/pair`; then the page waits for the desktop user to allow it.
 */
import { computed, onBeforeUnmount, ref } from "vue";
import {
  MAX_NAME,
  codeFromHash,
  createPairMachine,
  defaultDeviceName,
  fetchSession,
  type PairState,
} from "../remote/pairing.js";

const props = defineProps<{ initialCode?: string }>();
const emit = defineEmits<{ paired: [] }>();

const machine = createPairMachine({
  fetch: (input, init) => fetch(input, { credentials: "same-origin", ...init }),
  isPaired: async () => (await fetchSession((i, o) => fetch(i, o)))?.paired === true,
});
const pair = ref<PairState>(machine.state());
const off = machine.subscribe((s) => {
  pair.value = s;
  if (s.phase === "allowed") emit("paired");
});
onBeforeUnmount(() => {
  off();
  machine.cancel();
});

const code = ref((props.initialCode ?? codeFromHash("")).slice(0, 6));
const name = ref(defaultDeviceName(globalThis.navigator?.userAgent ?? ""));
const busy = computed(() => pair.value.phase === "sending" || pair.value.phase === "waiting");
const failed = computed(() => !["idle", "sending", "waiting", "allowed"].includes(pair.value.phase));

function onCode(e: Event): void {
  code.value = (e.target as HTMLInputElement).value.replace(/\D/g, "").slice(0, 6);
}
function submit(): void {
  if (busy.value) return;
  void machine.submit(code.value, name.value);
}
function again(): void {
  machine.cancel();
  pair.value = { phase: "idle", message: "" };
}
</script>

<template>
  <main class="pair">
    <h1>Pair this device</h1>
    <template v-if="pair.phase === 'waiting'">
      <div class="wait" role="status">
        <span class="spin" aria-hidden="true"></span>
        <p>{{ pair.message }}</p>
        <template v-if="pair.word">
          <p class="word">{{ pair.word }}</p>
          <p class="mw-note">Allow “{{ name }}” on the desktop only if it shows these same words.</p>
        </template>
        <p v-else class="mw-note">Allow “{{ name }}” in Maomi on the desktop.</p>
      </div>
      <button type="button" class="mw-btn big" @click="again">Cancel</button>
    </template>
    <form v-else class="form" @submit.prevent="submit">
      <p class="mw-note">Open Settings &gt; Remote &gt; Pair a device on the desktop and enter the code it shows.</p>
      <label class="fld">
        <span>Code</span>
        <input
          class="mw-input code"
          type="text"
          inputmode="numeric"
          autocomplete="one-time-code"
          maxlength="6"
          placeholder="000000"
          :value="code"
          :disabled="busy"
          :aria-invalid="pair.phase === 'bad-code' || pair.phase === 'wrong-code'"
          @input="onCode"
        />
      </label>
      <label class="fld">
        <span>Device name</span>
        <input
          v-model="name"
          class="mw-input"
          type="text"
          :maxlength="MAX_NAME"
          autocomplete="off"
          :disabled="busy"
        />
      </label>
      <p v-if="failed" class="mw-note err" role="alert">{{ pair.message }}</p>
      <button type="submit" class="mw-btn mw-btn--primary big" :disabled="busy">
        {{ pair.phase === "sending" ? "Sending…" : "Pair" }}
      </button>
    </form>
  </main>
</template>

<style scoped>
.pair {
  display: flex;
  flex-direction: column;
  gap: 16px;
  width: 100%;
  max-width: 420px;
  margin: 0 auto;
  padding: max(24px, env(safe-area-inset-top)) 20px max(24px, env(safe-area-inset-bottom));
  overflow-y: auto;
}
h1 {
  margin: 8px 0 0;
  font-size: 20px;
  color: var(--mw-heading);
}
.form {
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.fld {
  display: grid;
  gap: 5px;
  font-size: 12px;
  color: var(--mw-muted);
}
.mw-input {
  min-height: 46px;
  padding: 0 12px;
  font-size: 16px;
}
.code {
  font-family: var(--mw-font-mono);
  font-size: 24px;
  letter-spacing: 0.25em;
  text-align: center;
}
.big {
  min-height: 48px;
  font-size: 15px;
}
.err {
  color: var(--mw-error);
  margin: 0;
}
.wait {
  display: grid;
  justify-items: center;
  gap: 8px;
  padding: 28px 12px;
  text-align: center;
  background: var(--mw-panel2);
  border: 1px solid var(--mw-border);
  border-radius: 12px;
}
.wait p {
  margin: 0;
}
.wait .word {
  font-size: 22px;
  font-weight: 600;
  color: var(--mw-fg-emph);
}
.spin {
  width: 28px;
  height: 28px;
  border: 3px solid var(--mw-track);
  border-top-color: var(--mw-accent);
  border-radius: 50%;
  animation: turn 0.9s linear infinite;
}
@keyframes turn {
  to {
    transform: rotate(360deg);
  }
}
@media (prefers-reduced-motion: reduce) {
  .spin {
    animation-duration: 3s;
  }
}
</style>
