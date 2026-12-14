<script setup lang="ts">
/** Root: asks `/api/session`, then shows the pairing page or the paired page. */
import { onMounted, ref } from "vue";
import { fetchSession } from "./remote/pairing.js";
import LiveRoot from "./screens/LiveRoot.vue";
import PairScreen from "./screens/PairScreen.vue";

const props = defineProps<{ initialCode: string }>();

const stage = ref<"boot" | "pair" | "live" | "offline">("boot");
/** The QR code applies to the first pairing only. */
const code = ref(props.initialCode);

async function check(): Promise<void> {
  stage.value = "boot";
  const s = await fetchSession((i, o) => fetch(i, o));
  stage.value = s === null ? "offline" : s.paired ? "live" : "pair";
}
onMounted(() => {
  void check();
  // The cached shell opens offline; ask again once the phone is back online.
  window.addEventListener("online", () => {
    if (stage.value === "offline") void check();
  });
});
</script>

<template>
  <div class="mw-root app">
    <p v-if="stage === 'boot'" class="msg mw-note" role="status">Loading…</p>
    <div v-else-if="stage === 'offline'" class="msg" role="alert">
      <p>Could not reach the desktop.</p>
      <button type="button" class="mw-btn mw-btn--primary big" @click="check">Try again</button>
    </div>
    <PairScreen v-else-if="stage === 'pair'" :initial-code="code" @paired="stage = 'live'; code = ''" />
    <LiveRoot v-else @revoked="check" />
  </div>
</template>

<style scoped>
.app {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
}
.msg {
  display: grid;
  justify-items: center;
  gap: 12px;
  padding: 48px 20px;
  text-align: center;
}
.big {
  min-height: 48px;
  padding: 0 24px;
  font-size: 15px;
}
</style>
