/**
 * Bounds for every numeric field in Settings.
 * They match the clamps in `update_settings` (and font size / max results on load).
 * Typing keeps the raw text. These bounds apply on blur and on save.
 */
export type NumberBound = {
  min: number;
  max: number;
  /** Stored value when the number is missing or not a number. */
  fallback: number;
  /** Cleared field on blur/save. Defaults to `fallback`. */
  empty?: number;
  step?: number;
};

/** Same cap as `mail_sync_interval_secs.min(7 * 24 * 3600)` in update_settings. */
const WEEK_SECS = 7 * 24 * 3600;

function numberBound(bound: NumberBound): NumberBound {
  return bound;
}

export const SETTINGS_NUMBER_BOUNDS = {
  maxResults: numberBound({ min: 1, max: 50, fallback: 10 }),
  fontSize: numberBound({ min: 11, max: 24, fallback: 14 }),
  popupWidth: numberBound({ min: 320, max: 1200, fallback: 640 }),
  popupHeight: numberBound({ min: 280, max: 1000, fallback: 520 }),
  remoteServerPort: numberBound({ min: 1, max: 65535, fallback: 17890 }),
  remoteTimeoutMs: numberBound({ min: 500, max: 60_000, fallback: 3000 }),
  mailDaysBack: numberBound({ min: 1, max: 3650, fallback: 730 }),
  mailSyncIntervalSecs: numberBound({
    min: 0,
    max: WEEK_SECS,
    fallback: 3600,
    empty: 0,
    step: 60,
  }),
  calendarDaysBack: numberBound({ min: 0, max: 365, fallback: 7, empty: 0 }),
  calendarDaysAhead: numberBound({ min: 1, max: 365, fallback: 60 }),
  calendarSyncIntervalSecs: numberBound({
    min: 0,
    max: WEEK_SECS,
    fallback: 3600,
    empty: 0,
    step: 60,
  }),
  chatworkSyncIntervalMins: numberBound({
    min: 0,
    max: 7 * 24 * 60,
    fallback: 60,
    empty: 0,
    step: 5,
  }),
  llmTimeoutMs: numberBound({ min: 5000, max: 1_800_000, fallback: 1_800_000 }),
  llmMaxContextTokens: numberBound({ min: 16_384, max: 1_048_576, fallback: 131_072 }),
  llmSearchTopK: numberBound({ min: 1, max: 16, fallback: 4 }),
  searxngTimeoutMs: numberBound({ min: 5000, max: 30_000, fallback: 8000 }),
  llmWebSearchTopK: numberBound({ min: 1, max: 8, fallback: 5 }),
};

export type SettingsNumberKey = keyof typeof SETTINGS_NUMBER_BOUNDS;

export function clampSettingsNumber(value: unknown, bound: NumberBound): number {
  const n = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(n)) return bound.fallback;
  return Math.min(bound.max, Math.max(bound.min, Math.round(n)));
}

/** Blank becomes the field's empty value. Anything else is rounded into range. */
export function commitSettingsNumber(raw: string, bound: NumberBound): number {
  const text = raw.trim();
  if (!text) return clampSettingsNumber(bound.empty ?? bound.fallback, bound);
  return clampSettingsNumber(Number(text), bound);
}

export function clampSettingsData<T extends Record<SettingsNumberKey, number>>(data: T): T {
  const record = data as Record<SettingsNumberKey, number>;
  for (const key of Object.keys(SETTINGS_NUMBER_BOUNDS) as SettingsNumberKey[]) {
    record[key] = clampSettingsNumber(record[key], SETTINGS_NUMBER_BOUNDS[key]);
  }
  return data;
}

/** Apply in-progress text, then clamp every numeric field so a save cannot leave an invalid number. */
export function applyNumberDrafts<T extends Record<SettingsNumberKey, number>>(
  settings: T,
  drafts: Partial<Record<SettingsNumberKey, string>>,
): T {
  const next = { ...settings };
  const record = next as Record<SettingsNumberKey, number>;
  for (const key of Object.keys(drafts) as SettingsNumberKey[]) {
    const raw = drafts[key];
    if (typeof raw !== "string" || !(key in SETTINGS_NUMBER_BOUNDS)) continue;
    record[key] = commitSettingsNumber(raw, SETTINGS_NUMBER_BOUNDS[key]);
  }
  return clampSettingsData(next);
}
