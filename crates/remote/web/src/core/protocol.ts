/**
 * UI <-> host message protocol, trimmed from AgentSummary `shared/core/src/protocol.ts` to the frames the remote
 * page uses (see `crates/remote/PROTOCOL.md`). The server sends `init` without a snapshot, plus `remotePanels`
 * and `chatResync`.
 */
import type { HostActionCall } from "./hostActions.js";
import type { ChatEventMessage } from "./chat/chatTypes.js";
import type { Panel } from "./remote.js";

export const PROTOCOL_VERSION = 1;

export interface ThemeInfo {
  skin: "aurora" | "luxcat" | "mochi";
  mode: "dark" | "light" | "high-contrast" | "high-contrast-light";
}

const THEME_SKINS: readonly string[] = ["aurora", "luxcat", "mochi"];
const THEME_MODES: readonly string[] = ["dark", "light", "high-contrast", "high-contrast-light"];

/** A clean copy of a theme from the wire; a skin without CSS in this page becomes `aurora`. */
export function pageTheme(value: unknown): ThemeInfo {
  const { skin, mode } = (typeof value === "object" && value !== null ? value : {}) as {
    skin?: unknown;
    mode?: unknown;
  };
  const s = typeof skin === "string" && THEME_SKINS.includes(skin) ? skin : "aurora";
  const m = typeof mode === "string" && THEME_MODES.includes(mode) ? mode : "dark";
  return { skin: s as ThemeInfo["skin"], mode: m as ThemeInfo["mode"] };
}

export interface ProtocolError {
  code: string;
  message: string;
}

/** What the desktop tells the page about itself in `init`. */
export interface RemoteInfo {
  device: { id: string; name: string };
  panels: Panel[];
}

export interface HostInfo {
  kind: string;
  version: string;
  capabilities: string[];
  /** Not sent by the server; the page fills it in. */
  platform: string;
}

export interface InitMessage {
  type: "init";
  protocolVersion: number;
  host: Omit<HostInfo, "platform">;
  theme: ThemeInfo;
  remote: RemoteInfo;
}

export interface ThemeMessage {
  type: "theme";
  theme: ThemeInfo;
}

export interface RemotePanelsMessage {
  type: "remotePanels";
  panels: Panel[];
}

export interface ChatResyncMessage {
  type: "chatResync";
  chatId: string;
}

export type ActionResultMessage =
  | { type: "actionResult"; requestId: string; ok: true; result?: unknown }
  | { type: "actionResult"; requestId: string; ok: false; error: ProtocolError };

/**
 * The socket opened, dropped, was revoked, or was replaced by a newer page (local to the page, never on the wire).
 */
export interface LinkMessage {
  type: "link";
  state: "open" | "closed" | "revoked" | "replaced" | "locked";
}

export type HostToUi =
  | InitMessage
  | ThemeMessage
  | RemotePanelsMessage
  | ChatResyncMessage
  | ChatEventMessage
  | ActionResultMessage
  | LinkMessage;

export interface ReadyMessage {
  type: "ready";
  protocolVersion: number;
}

export interface ActionMessage {
  type: "action";
  requestId: string;
  action: HostActionCall;
}

export type UiToHost = ReadyMessage | ActionMessage;

export interface UiEndpoint {
  post(message: UiToHost): void;
  subscribe(handler: (message: HostToUi) => void): () => void;
}

const HOST_TO_UI_TYPES: readonly string[] = [
  "init",
  "theme",
  "remotePanels",
  "chatResync",
  "chatEvent",
  "actionResult",
];

export function isHostToUi(value: unknown): value is HostToUi {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as { type?: unknown }).type === "string" &&
    HOST_TO_UI_TYPES.includes((value as { type: string }).type)
  );
}
