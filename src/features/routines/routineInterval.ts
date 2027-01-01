/** Same range as routine schedule parsing: 1 to 1440 minutes. */
export const ROUTINE_INTERVAL_MIN = 1;
export const ROUTINE_INTERVAL_MAX = 1440;
export const ROUTINE_INTERVAL_FALLBACK = 30;

/** Round and clamp only when the field blurs or the form is saved. */
export function commitRoutineIntervalMinutes(raw: string): number {
  const text = raw.trim();
  if (!text) return ROUTINE_INTERVAL_FALLBACK;
  const n = Number(text);
  if (!Number.isFinite(n)) return ROUTINE_INTERVAL_FALLBACK;
  return Math.min(ROUTINE_INTERVAL_MAX, Math.max(ROUTINE_INTERVAL_MIN, Math.round(n)));
}
