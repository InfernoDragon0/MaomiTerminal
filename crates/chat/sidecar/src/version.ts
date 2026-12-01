/** `2.1.287 (Claude Code)` → `[2, 1, 287]`, or null. Copied from AgentSummary `installers/mod.ts`. */
export function parseClaudeVersion(stdout: string): number[] | null {
  const m = /(\d+)\.(\d+)\.(\d+)/.exec(stdout);
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}
