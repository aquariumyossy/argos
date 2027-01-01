export type NoteSourcePlace = {
  label?: string;
  page?: number | null;
  path?: string;
};

function isPdfSource(path: string | undefined): boolean {
  return (path ?? "").trim().toLowerCase().endsWith(".pdf");
}

function labelHasPage(label: string, page: number): boolean {
  const digits = String(page);
  const patterns = [
    new RegExp(`(?:^|[^0-9])p\\.${digits}(?:[^0-9]|$)`, "i"),
    new RegExp(`(?:^|[^0-9])${digits}ページ(?:[^0-9]|$)`),
    new RegExp(`(?:^|[^0-9])ページ${digits}(?:[^0-9]|$)`),
    new RegExp(`(?:^|[^0-9])${digits}頁(?:[^0-9]|$)`),
    new RegExp(`(?:^|[^0-9])頁${digits}(?:[^0-9]|$)`),
  ];
  return patterns.some((pattern) => pattern.test(label));
}

const EXCERPT_HEAD_MAX = 80;

/** Page or unit label shown next to a kept source, when the snapshot has one. */
export function noteSourcePlaceText(snap: NoteSourcePlace): string {
  const parts: string[] = [];
  const label = (snap.label ?? "").trim();
  if (label) parts.push(label);
  if (
    isPdfSource(snap.path) &&
    snap.page != null &&
    Number.isFinite(snap.page) &&
    snap.page > 0
  ) {
    const pageText = `p.${snap.page}`;
    if (!labelHasPage(label, snap.page)) parts.push(pageText);
  }
  return parts.join(" · ");
}

/** First line of a kept excerpt, shortened for hover. Empty when there is no body. */
export function noteSourceExcerptHead(body: string, max = EXCERPT_HEAD_MAX): string {
  const text = body.replace(/\s+/g, " ").trim();
  if (!text) return "";
  const chars = [...text];
  if (chars.length <= max) return text;
  return `${chars.slice(0, max).join("")}…`;
}

export function noteSourceHoverTitle(args: {
  body: string;
  web: boolean;
}): string {
  const excerpt = noteSourceExcerptHead(args.body);
  if (excerpt) return excerpt;
  return args.web ? "ページを開く" : "プレビュー";
}
