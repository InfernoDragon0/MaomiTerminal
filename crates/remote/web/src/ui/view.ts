/**
 * Pure view helper kept from AgentSummary `shared/ui/src/view.ts` (the agent filters, project views and permission
 * grouping belong to the dashboard and are not copied).
 */

/** Longest string rendered from snapshot data in one cell (security checklist C3). */
export const MAX_TEXT = 256;

/** Caps a data string for display. Rendered through Vue text interpolation only (never HTML). */
export function clip(value: string | undefined | null, max = MAX_TEXT): string {
  if (value === undefined || value === null) return "";
  const s = String(value);
  return s.length > max ? `${s.slice(0, max - 1)}…` : s;
}
