/** Shared unread-count helpers for the nav badge. */

export function chatUnreadBadgeLabel(count: number): string {
  if (!Number.isFinite(count) || count <= 0) return "";
  if (count >= 10) return "9+";
  return String(Math.floor(count));
}

export function chatUnreadAriaLabel(count: number): string {
  if (count <= 0) return "チャット";
  return `チャット（未読 ${chatUnreadBadgeLabel(count)}）`;
}