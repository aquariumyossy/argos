import DOMPurify from "dompurify";

/**
 * Indexed Markdown is untrusted, and `marked` keeps raw HTML. The preview
 * inserts that HTML into the app webview, which can call Tauri. This pass
 * runs before any further DOM walks so a clobbered `getElementById` cannot
 * throw while the article layout is applied.
 *
 * The instance is separate from the default DOMPurify export. Mermaid
 * sanitizes on that export, and these hooks must not apply there.
 */
const previewPurify = DOMPurify();

const ACTIVE_TAGS = [
  "script",
  "iframe",
  "object",
  "embed",
  "applet",
  "frame",
  "frameset",
  "link",
  "meta",
  "base",
  "style",
  "svg",
  "math",
  "form",
  "button",
  "video",
  "audio",
  "source",
  "track",
  "canvas",
  "noscript",
  "noembed",
  "noframes",
  "template",
  "map",
  "area",
];

/** Presentational CSS is not used by Markdown output. `style` can still carry URLs. */
const FORBID_ATTR = [
  "style",
  "formaction",
  "ping",
  "srcdoc",
  "download",
  "usemap",
  "background",
];

const URL_ATTRS = new Set([
  "src",
  "href",
  "xlink:href",
  "action",
  "formaction",
  "poster",
  "data",
  "background",
  "cite",
]);

const SAFE_SCHEMES = new Set(["http", "https", "mailto", "tel"]);

/** Raster images only. SVG data URLs can carry script even when used as an image. */
const RASTER_DATA_IMAGE =
  /^data:image\/(?:png|jpeg|gif|webp|bmp|avif)[;,]/i;

const PURIFY_CONFIG = {
  USE_PROFILES: { html: true as const },
  FORBID_TAGS: ACTIVE_TAGS,
  FORBID_ATTR,
  ALLOW_DATA_ATTR: false,
};

function compactUrl(value: string): string {
  return value.replace(/[\u0000-\u0020\u00a0]+/g, "");
}

/** Links. Relative URLs and http(s)/mailto/tel stay. Script schemes do not. */
function isSafeUrl(value: string): boolean {
  const compact = compactUrl(value);
  if (!compact) return false;
  const match = /^([a-z][a-z0-9+.-]*):/i.exec(compact);
  if (!match) return true;
  return SAFE_SCHEMES.has((match[1] ?? "").toLowerCase());
}

/**
 * Image sources that stay on this document.
 * Browsers treat `\` as `/`, so `/\\host` is `//host` and leaves the origin.
 * Raster data URLs stay. http(s), protocol-relative, and UNC do not load.
 */
export function isSafeImageUrl(value: string): boolean {
  const compact = compactUrl(value);
  if (!compact) return false;
  if (RASTER_DATA_IMAGE.test(compact)) return true;
  if (compact.startsWith("//") || compact.startsWith("\\")) return false;
  if (typeof location === "undefined" || !location.href) return false;
  let resolved: URL;
  try {
    resolved = new URL(compact, location.href);
  } catch {
    return false;
  }
  return resolved.origin === location.origin && resolved.origin !== "null";
}

function srcsetIsSafe(value: string): boolean {
  const parts = value.split(",");
  let any = false;
  for (const part of parts) {
    const url = part.trim().split(/\s+/)[0] ?? "";
    if (!url) continue;
    any = true;
    if (!isSafeImageUrl(url)) return false;
  }
  return any;
}

function dropNode(node: Node) {
  node.parentNode?.removeChild(node);
}

function replaceExternalImages(root: HTMLElement) {
  const images = Array.from(root.querySelectorAll("img"));
  for (const img of images) {
    const src = img.getAttribute("src");
    if (src && isSafeImageUrl(src)) continue;
    const alt = img.getAttribute("alt") ?? "";
    img.replaceWith(root.ownerDocument.createTextNode(alt));
  }
}

if (previewPurify.isSupported) {
  previewPurify.addHook("uponSanitizeElement", (node, data) => {
    if (data.tagName !== "input" || !(node instanceof Element)) return;
    const type = (node.getAttribute("type") ?? "").toLowerCase();
    if (type !== "checkbox") dropNode(node);
  });

  previewPurify.addHook("uponSanitizeAttribute", (node, data) => {
    const name = data.attrName.toLowerCase();
    if (name === "srcset") {
      if (!srcsetIsSafe(data.attrValue)) data.keepAttr = false;
      return;
    }
    if (!URL_ATTRS.has(name)) return;
    const imageSrc = name === "src" && node.tagName.toLowerCase() === "img";
    if (imageSrc) {
      if (!isSafeImageUrl(data.attrValue)) data.keepAttr = false;
      return;
    }
    if (!isSafeUrl(data.attrValue)) data.keepAttr = false;
  });
}

function escapeAll(html: string): string {
  return html
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/** Sanitized body element. Null when this environment cannot run DOMPurify. */
export function sanitizePreviewElement(html: string): HTMLElement | null {
  if (!previewPurify.isSupported) return null;
  const clean = previewPurify.sanitize(html, {
    ...PURIFY_CONFIG,
    RETURN_DOM: true,
  });
  if (!(clean instanceof HTMLElement)) return null;
  replaceExternalImages(clean);
  return clean;
}

/** Last step before `dangerouslySetInnerHTML` when no further DOM edits are needed. */
export function sanitizePreviewHtml(html: string): string {
  const root = sanitizePreviewElement(html);
  if (!root) return escapeAll(html);
  return root.innerHTML;
}
