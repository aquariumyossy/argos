/** Compact local clock for a user prompt. Same `M/D HH:mm` as note history. */
export function formatChatSentAt(unixSeconds: unknown): string {
  const unix = typeof unixSeconds === "number" ? unixSeconds : Number(unixSeconds);
  if (!Number.isFinite(unix) || unix <= 0) return "";
  const date = new Date(unix * 1000);
  if (Number.isNaN(date.getTime())) return "";
  const month = date.getMonth() + 1;
  const day = date.getDate();
  const hh = String(date.getHours()).padStart(2, "0");
  const mm = String(date.getMinutes()).padStart(2, "0");
  return `${month}/${day} ${hh}:${mm}`;
}

export function chatSentAtIso(unixSeconds: unknown): string {
  const unix = typeof unixSeconds === "number" ? unixSeconds : Number(unixSeconds);
  if (!Number.isFinite(unix) || unix <= 0) return "";
  const date = new Date(unix * 1000);
  if (Number.isNaN(date.getTime())) return "";
  return date.toISOString();
}
