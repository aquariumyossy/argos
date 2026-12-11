import { openUrl } from "@tauri-apps/plugin-opener";

const HTTP_URL = /^https?:\/\//i;

/**
 * URL the preview may hand to `opener:allow-open-url`.
 * That permission is http(s) only, so mailto stays in the HTML but is not opened.
 */
export function externalPreviewUrl(href: string | null): string | null {
  if (!href) return null;
  const url = href.trim();
  if (!url || /\s/.test(url)) return null;
  if (!HTTP_URL.test(url)) return null;
  return url;
}

/** Stop the webview from following the link. Open http(s) in the system browser. */
export function handlePreviewLinkClick(event: {
  target: EventTarget | null;
  currentTarget?: EventTarget | null;
  preventDefault: () => void;
}): void {
  const raw = event.target;
  if (!(raw instanceof Element)) return;
  const anchor = raw.closest("a, area");
  if (!(anchor instanceof HTMLAnchorElement || anchor instanceof HTMLAreaElement)) return;
  const scope = event.currentTarget;
  if (scope instanceof Node && !scope.contains(anchor)) return;
  // Primary click, Shift/Ctrl/Meta-click, and auxclick (middle button) all
  // follow the link or open another window unless the default is cancelled.
  event.preventDefault();
  const url = externalPreviewUrl(anchor.getAttribute("href"));
  if (!url) return;
  void openUrl(url).catch(() => {});
}
