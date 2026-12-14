/** The answer to `POST /api/unlock` as the lock screen shows it: a state to move to, or a line to show. */
export function unlockMessage(status: number, left?: number): "unlocked" | "revoked" | string {
  if (status === 204) return "unlocked";
  // The last wrong PIN unpaired this phone.
  if (status === 401) return "revoked";
  if (status === 403) {
    if (left === 1) return "Wrong PIN. One try left before this phone is unpaired.";
    return left === undefined ? "Wrong PIN." : `Wrong PIN. ${left} tries left.`;
  }
  return "Could not unlock. Try again.";
}
