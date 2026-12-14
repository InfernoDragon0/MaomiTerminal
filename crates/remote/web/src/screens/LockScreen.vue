<script setup lang="ts">
/** The desktop's PIN lock: asks for the PIN set in Settings > Remote, then `POST /api/unlock`. */
import { ref } from "vue";
import { unlockMessage } from "../remote/lock.js";

const emit = defineEmits<{ unlocked: []; revoked: [] }>();

const pin = ref("");
const busy = ref(false);
const message = ref("");

async function submit(): Promise<void> {
  if (busy.value) return;
  busy.value = true;
  message.value = "";
  try {
    const res = await fetch("/api/unlock", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ pin: pin.value }),
    });
    const left = res.status === 403 ? ((await res.json()) as { left?: number }).left : undefined;
    const outcome = unlockMessage(res.status, left);
    if (outcome === "unlocked") emit("unlocked");
    else if (outcome === "revoked") emit("revoked");
    else message.value = outcome;
  } catch {
    message.value = "Could not reach the desktop. Try again.";
  } finally {
    busy.value = false;
    pin.value = "";
  }
}
</script>

<template>
  <form class="lock" @submit.prevent="submit">
    <h1>Locked</h1>
    <p class="mw-note">Enter the PIN set in Settings &gt; Remote on the desktop.</p>
    <input
      v-model="pin"
      class="mw-input pin"
      type="password"
      inputmode="numeric"
      autocomplete="off"
      maxlength="12"
      aria-label="PIN"
      autofocus
    />
    <button type="submit" class="mw-btn mw-btn--primary big" :disabled="busy || pin.length < 4">Unlock</button>
    <p v-if="message" class="err" role="alert">{{ message }}</p>
  </form>
</template>

<style scoped>
.lock {
  display: grid;
  justify-items: center;
  gap: 12px;
  padding: 48px 20px;
  text-align: center;
}
h1 {
  margin: 0;
  font-size: 20px;
}
.pin {
  width: 12ch;
  text-align: center;
  font-size: 22px;
  letter-spacing: 0.2em;
}
.big {
  min-height: 48px;
  padding: 0 24px;
  font-size: 15px;
}
.err {
  color: var(--mw-error);
}
</style>
