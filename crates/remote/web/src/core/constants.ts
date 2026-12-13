import type { AgentKind } from "./types.js";

export const AGENT_KINDS: readonly AgentKind[] = ["claude", "codex"];
export const AGENT_LABELS: Readonly<Record<AgentKind, string>> = { claude: "Claude Code", codex: "Codex" };
