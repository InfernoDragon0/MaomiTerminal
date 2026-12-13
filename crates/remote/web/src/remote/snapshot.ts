/**
 * The minimal `Snapshot` and `HostInfo` the copied state needs. The remote server sends neither (`init` carries
 * `remote` instead), so the page builds them here.
 */
import type { ClaudeLimits, HostInfo, RemoteInfo } from "@maomi/core";

/** What the chat panel reads from AgentSummary's `Snapshot`; the rest of it does not exist on this page. */
export interface Snapshot {
  limits: { claude: ClaudeLimits | null };
  settings: { chatIdleCloseMin: number };
}

export function buildSnapshot(_remote: RemoteInfo): Snapshot {
  // The desktop owns each chat and keeps it open, so the idle timer of the original panel stays off (0).
  return { limits: { claude: null }, settings: { chatIdleCloseMin: 0 } };
}

export function buildHostInfo(host: { kind: string; version: string; capabilities: string[] }): HostInfo {
  return { kind: host.kind, version: host.version, capabilities: host.capabilities, platform: "remote" };
}
