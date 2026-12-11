import DOMPurify from "dompurify";

/**
 * Indexed Markdown is untrusted, and `marked` keeps raw HTML. The preview
 * inserts that HTML into the app webview, which can call Tauri. This pass
 * runs after Markdown is rendered so ordinary headings, lists, tables, code,
 * links, and safe images stay, and active content does not.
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
];

/** Presentational CSS is not used by Markdown output. `style` can still carry URLs. */
const FORBID_ATTR = ["style", "formaction", "ping", "srcdoc"];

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

function compactUrl(value: string): string {
  return value.replace(/[\u0000-\u0020\u00a0]+/g, "");
}

function isSafeUrl(value: string, allowRasterData: boolean): boolean {
  const compact = compactUrl(value);
  if (!compact) return false;
  if (allowRasterData && RASTER_DATA_IMAGE.test(compact)) return true;
  const match = /^([a-z][a-z0-9+.-]*):/i.exec(compact);
  if (!match) return true;
  return SAFE_SCHEMES.has((match[1] ?? "").toLowerCase());
}

function srcsetIsSafe(value: string): boolean {
  const parts = value.split(",");
  let any = false;
  for (const part of parts) {
    const url = part.trim().split(/\s+/)[0] ?? "";
    if (!url) continue;
    any = true;
    if (!isSafeUrl(url, true)) return false;
  }
  return any;
}

function dropNode(node: Node) {
  node.parentNode?.removeChild(node);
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
    const allowRaster = name === "src" && node.tagName.toLowerCase() === "img";
    if (!isSafeUrl(data.attrValue, allowRaster)) data.keepAttr = false;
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

/** Last step before `dangerouslySetInnerHTML`. Do not parse the result again. */
export function sanitizePreviewHtml(html: string): string {
  if (!previewPurify.isSupported) return escapeAll(html);
  return previewPurify.sanitize(html, {
    USE_PROFILES: { html: true },
    FORBID_TAGS: ACTIVE_TAGS,
    FORBID_ATTR,
    ALLOW_DATA_ATTR: false,
  });
}
