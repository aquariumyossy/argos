/** Shared pending-count helpers for the sidebar badge and the taskbar overlay. */

export function pendingBadgeLabel(count: number): string {
  if (!Number.isFinite(count) || count <= 0) return "";
  if (count >= 10) return "9+";
  return String(Math.floor(count));
}

export function pendingAriaLabel(count: number): string {
  if (count <= 0) return "行動予定";
  return `行動予定（確認待ち ${pendingBadgeLabel(count)}）`;
}
