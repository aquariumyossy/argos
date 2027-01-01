const STATUS_KEYS = [
  "mailLastSyncAt",
  "chatworkLastSyncAt",
  "calendarLastSyncAt",
  "calendarTruncated",
  "ocrEngine",
  "ocrPaused",
] as const;

type StatusKey = (typeof STATUS_KEYS)[number];

function formSnapshot<T extends Record<string, unknown>>(settings: T): Omit<T, StatusKey> {
  const next = { ...settings };
  for (const key of STATUS_KEYS) {
    delete next[key];
  }
  return next;
}

export function settingsFormDirty(
  current: Record<string, unknown> | null,
  saved: Record<string, unknown> | null,
  numberDrafts: Record<string, string>,
  chatworkTokenDraft: string,
): boolean {
  if (!current || !saved) return false;
  if (chatworkTokenDraft.trim()) return true;
  for (const [key, draft] of Object.entries(numberDrafts)) {
    if (draft !== String(saved[key] ?? "")) return true;
  }
  return JSON.stringify(formSnapshot(current)) !== JSON.stringify(formSnapshot(saved));
}
