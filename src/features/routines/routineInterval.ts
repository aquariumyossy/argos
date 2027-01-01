/** Same range as routine schedule parsing: 1 to 1440 minutes. */
export const ROUTINE_INTERVAL_MIN = 1;
export const ROUTINE_INTERVAL_MAX = 1440;
export const ROUTINE_INTERVAL_FALLBACK = 30;

/** Round and clamp only when the field blurs or the form is saved. A blank field keeps the previous value. */
export function commitRoutineIntervalMinutes(
  raw: string,
  previous = ROUTINE_INTERVAL_FALLBACK,
): number {
  const text = raw.trim();
  if (!text) return previous;
  const n = Number(text);
  if (!Number.isFinite(n)) return previous;
  return Math.min(ROUTINE_INTERVAL_MAX, Math.max(ROUTINE_INTERVAL_MIN, Math.round(n)));
}
