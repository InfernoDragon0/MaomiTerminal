/**
 * Protocol types for UI code. Single source of truth is `@maomi/core` (src/core/protocol.ts); this module only
 * re-exports it so components can import from one place.
 */
export {
  PROTOCOL_VERSION,
  createUiClient,
  isHostToUi,
  HostCallError,
  type HostToUi,
  type UiToHost,
  type UiEndpoint,
  type UiClient,
  type ThemeInfo,
  type InitMessage,
  type HostInfo,
  type ProtocolError,
} from "@maomi/core";
