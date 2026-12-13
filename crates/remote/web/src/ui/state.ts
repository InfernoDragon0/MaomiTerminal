/**
 * Reactive UI state fed by host messages. Components inject it via {@link MAOMI_STATE}.
 *
 * Trimmed from AgentSummary `shared/ui/src/state.ts`: the dashboard fields are gone. The remote server sends no
 * snapshot, so `snapshot` is the minimal one built from `init.remote` (see `remote/session.ts`).
 */
import { pageTheme, type Panel } from "@maomi/core";
import { reactive, type InjectionKey } from "vue";
import type { HostInfo, HostToUi, ThemeInfo, UiClient } from "./protocol.js";
import { buildHostInfo, buildSnapshot, type Snapshot } from "../remote/snapshot.js";

export interface Toast {
  id: number;
  level: "info" | "warn" | "error";
  message: string;
}

export interface MaomiState {
  /** `false` until the host's `init` arrived. */
  initialised: boolean;
  host: HostInfo | null;
  theme: ThemeInfo;
  snapshot: Snapshot | null;
  /** Last error pushed by the host (dismissable). */
  lastError: string | null;
  toasts: Toast[];
  /** The paired device and the desktop's open panels (live from `remotePanels`). */
  device: { id: string; name: string } | null;
  panels: Panel[];
  /** The socket is open (false while reconnecting). */
  online: boolean;
  /** Bumps on every `init`, i.e. after each (re)connect: mounted chats reattach. */
  epoch: number;
}

export const MAOMI_STATE: InjectionKey<MaomiState> = Symbol("maomi-state");
export const MAOMI_CLIENT: InjectionKey<UiClient> = Symbol("maomi-client");

export function applyTheme(theme: ThemeInfo, doc: Document | undefined = globalThis.document): void {
  if (!doc) return;
  doc.documentElement.dataset.mwTheme = theme.skin;
  doc.documentElement.dataset.mwMode = theme.mode;
}

let toastSeq = 0;
const TOAST_MS = 6000;
const MAX_TOASTS = 4;

/** Shows a transient message (auto-dismissed). */
export function pushToast(state: MaomiState, level: Toast["level"], message: string): void {
  const toast: Toast = { id: ++toastSeq, level, message: message.slice(0, 300) };
  state.toasts = [...state.toasts, toast].slice(-MAX_TOASTS);
  setTimeout(() => {
    state.toasts = state.toasts.filter((t) => t.id !== toast.id);
  }, TOAST_MS);
}

/** Creates the reactive state and wires it to the client's host messages. Returns an unsubscribe. */
export function createMaomiState(
  client: UiClient,
  options: { applyThemeToDocument: boolean },
): { state: MaomiState; stop: () => void } {
  const state = reactive<MaomiState>({
    initialised: false,
    host: null,
    theme: { skin: "aurora", mode: "dark" },
    snapshot: null,
    lastError: null,
    toasts: [],
    device: null,
    panels: [],
    online: false,
    epoch: 0,
  });
  const onMessage = (message: HostToUi): void => {
    switch (message.type) {
      case "init":
        state.initialised = true;
        state.host = buildHostInfo(message.host);
        state.theme = pageTheme(message.theme);
        state.snapshot = buildSnapshot(message.remote);
        state.device = message.remote.device;
        state.panels = message.remote.panels;
        state.online = true;
        state.epoch++;
        if (options.applyThemeToDocument) applyTheme(state.theme);
        break;
      case "theme":
        state.theme = pageTheme(message.theme);
        if (options.applyThemeToDocument) applyTheme(state.theme);
        break;
      case "remotePanels":
        state.panels = message.panels;
        break;
      case "link":
        // `online` turns true with `init` (the server answers `ready` with it), not with the bare socket.
        if (message.state !== "open") state.online = false;
        break;
      default:
        break;
    }
  };
  const stop = client.onMessage(onMessage);
  return { state, stop };
}
