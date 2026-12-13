/**
 * Vue composables shared by the components. Trimmed from AgentSummary `shared/ui/src/composables.ts`: the injected
 * state/client, a ticking clock, `errorText` and `safeCall` (the dashboard's flows are not copied).
 */
import { inject, onBeforeUnmount, onMounted, ref, type Ref } from "vue";
import { HostCallError, type UiClient } from "./protocol.js";
import { MAOMI_CLIENT, MAOMI_STATE, pushToast, type MaomiState } from "./state.js";

export interface Maomi {
  state: MaomiState;
  client: UiClient;
}

/** Injected state + client. Components are only ever rendered inside the page's root. */
export function useMaomi(): Maomi {
  const state = inject(MAOMI_STATE);
  const client = inject(MAOMI_CLIENT);
  if (!state || !client) throw new Error("Component rendered outside the page root");
  return { state, client };
}

/** A clock ref that ticks every `intervalMs` while the component is mounted. */
export function useNow(intervalMs = 1000): Ref<number> {
  const now = ref(Date.now());
  let timer: ReturnType<typeof setInterval> | undefined;
  onMounted(() => {
    timer = setInterval(() => (now.value = Date.now()), intervalMs);
  });
  onBeforeUnmount(() => {
    if (timer !== undefined) clearInterval(timer);
  });
  return now;
}

/** A thrown value as a message for the UI (host call errors carry the host's text). */
export function errorText(err: unknown): string {
  if (err instanceof HostCallError || err instanceof Error) return err.message;
  return String(err);
}

/** Runs a host call, surfacing failures as an error toast. Resolves `true` on success. */
export async function safeCall(m: Maomi, run: (client: UiClient) => Promise<unknown>): Promise<boolean> {
  try {
    await run(m.client);
    return true;
  } catch (err) {
    pushToast(m.state, "error", errorText(err));
    return false;
  }
}
