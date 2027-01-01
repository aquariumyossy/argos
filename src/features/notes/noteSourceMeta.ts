export type NoteSourcePlace = {
  label?: string;
  page?: number | null;
};

const EXCERPT_HEAD_MAX = 80;

/** Page or unit label shown next to a kept source, when the snapshot has one. */
export function noteSourcePlaceText(snap: NoteSourcePlace): string {
  const parts: string[] = [];
  const label = (snap.label ?? "").trim();
  if (label) parts.push(label);
  if (snap.page != null && Number.isFinite(snap.page)) {
    const pageText = `p.${snap.page}`;
    const pageDigits = String(snap.page);
    const labelHasPage =
      label.includes(pageText) ||
      label.includes(`${pageDigits}ページ`) ||
      label.includes(`頁${pageDigits}`) ||
      label.includes(`ページ${pageDigits}`);
    if (!labelHasPage) parts.push(pageText);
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
