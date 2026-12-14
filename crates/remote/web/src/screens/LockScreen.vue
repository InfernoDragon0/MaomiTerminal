<script setup lang="ts">
/**
 * The desktop's PIN lock. Unlocks with this phone's passkey (Face ID, or the phone's passcode when Face ID fails)
 * or with the PIN set in Settings > Remote. After a PIN unlock it offers to set up a passkey.
 */
import { ref } from "vue";
import { unlockMessage } from "../remote/lock.js";
import {
  passkeysAvailable,
  preloadOptions,
  registerPasskey,
  unlockWithPasskey,
  type Preloaded,
} from "../remote/passkey.js";

const props = defineProps<{ passkey: boolean; passkeySetup: boolean }>();
const emit = defineEmits<{ unlocked: []; revoked: [] }>();

const pin = ref("");
const busy = ref(false);
const message = ref("");
/** After a PIN unlock: "Use Face ID next time?". */
const offer = ref(false);
const canPasskey = passkeysAvailable();
// Challenges are fetched before the tap (see preloadOptions).
const unlockOptions: Preloaded | null = canPasskey && props.passkey ? preloadOptions("unlock") : null;
let registerOptions: Preloaded | null = null;

/** Applies an `/api/unlock` answer; true when unlocked. */
async function apply(res: Response): Promise<boolean> {
  const left = res.status === 403 ? ((await res.json()) as { left?: number }).left : undefined;
  const outcome = unlockMessage(res.status, left);
  if (outcome === "unlocked") return true;
  if (outcome === "revoked") emit("revoked");
  else message.value = outcome;
  return false;
}

async function withPin(): Promise<void> {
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
    if (await apply(res)) {
      if (canPasskey && props.passkeySetup && !props.passkey) {
        registerOptions = preloadOptions("register");
        offer.value = true;
      }
      else emit("unlocked");
    }
  } catch {
    message.value = "Could not reach the desktop. Try again.";
  } finally {
    busy.value = false;
    pin.value = "";
  }
}

async function withPasskey(): Promise<void> {
  if (busy.value) return;
  busy.value = true;
  message.value = "";
  try {
    const res = await unlockWithPasskey((await unlockOptions?.take()) ?? null);
    if (!res) message.value = "Face ID did not work. Try again or use the PIN.";
    else if (await apply(res)) emit("unlocked");
  } catch {
    message.value = "Could not reach the desktop. Try again.";
  } finally {
    busy.value = false;
    unlockOptions?.refresh();
  }
}

async function setUp(): Promise<void> {
  busy.value = true;
  message.value = "";
  const failed = await registerPasskey((await registerOptions?.take()) ?? null);
  busy.value = false;
  if (failed) registerOptions?.refresh();
  if (failed) message.value = failed;
  else emit("unlocked");
}
</script>

<template>
  <div v-if="offer" class="lock">
    <h1>Unlocked</h1>
    <p class="mw-note">Unlock with Face ID next time? The PIN keeps working too.</p>
    <button type="button" class="mw-btn mw-btn--primary big" :disabled="busy" @click="setUp">Use Face ID</button>
    <button type="button" class="mw-btn big" :disabled="busy" @click="emit('unlocked')">Not now</button>
    <p v-if="message" class="err" role="alert">{{ message }}</p>
  </div>
  <form v-else class="lock" @submit.prevent="withPin">
    <h1>Locked</h1>
    <button
      v-if="passkey && canPasskey"
      type="button"
      class="mw-btn mw-btn--primary big"
      :disabled="busy"
      @click="withPasskey"
    >
      Unlock with Face ID
    </button>
    <p class="mw-note">Or enter the PIN set in Settings &gt; Remote on the desktop.</p>
    <input
      v-model="pin"
      class="mw-input pin"
      type="password"
      inputmode="numeric"
      autocomplete="off"
      maxlength="12"
      aria-label="PIN"
    />
    <button
      type="submit"
      class="mw-btn big"
      :class="{ 'mw-btn--primary': !(passkey && canPasskey) }"
      :disabled="busy || pin.length < 4"
    >
      Unlock with PIN
    </button>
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
