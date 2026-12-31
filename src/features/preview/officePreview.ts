export type OfficeAlign = "left" | "center" | "right" | "justify";

export type TextRun = {
  text: string;
  bold: boolean;
  italic: boolean;
  fontSizePt?: number;
  /** Typeface from the run or the document default. East Asian names included. */
  fontFamily?: string;
  underline?: boolean;
};

export type DocBlock =
  | {
      type: "paragraph";
      heading: number;
      align: OfficeAlign;
      runs: TextRun[];
      /** Starts a new sheet when an earlier sheet already has text. */
      pageBreakBefore?: boolean;
      /** Left indent in CSS pixels. Absent when the paragraph sits on the margin. */
      indentLeftPx?: number;
      /** Right indent in CSS pixels. */
      indentRightPx?: number;
      /** First-line indent in CSS pixels. Negative for a hanging indent. */
      textIndentPx?: number;
    }
  | {
      type: "table";
      rows: { cells: TableCell[] }[];
      colWidthsPx?: number[];
      /** False when the file turns every border off. Absent keeps the grid lines. */
      borders?: boolean;
    }
  | { type: "pageBreak" };

export type DocPage = {
  widthPx: number;
  heightPx: number;
  marginTopPx: number;
  marginRightPx: number;
  marginBottomPx: number;
  marginLeftPx: number;
  /** Indexes into `OfficePreview.blocks`, so the story is not copied per sheet. */
  blockIndices: number[];
};

export type TableCell = {
  blocks: DocBlock[];
  colspan: number;
  rowspan: number;
};

export type BorderEdge = {
  /** `thin`, `medium`, `thick`, `dotted`, `dashed`, or `double`. */
  style: string;
  /** CSS pixel weight of that Excel line. */
  weight: number;
  color?: string;
};

export type CellBorder = {
  left?: BorderEdge;
  right?: BorderEdge;
  top?: BorderEdge;
  bottom?: BorderEdge;
};

export type CellStyle = {
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  fontSizePt?: number;
  /** `#RRGGBB`. Omitted for automatic or black text. */
  fontColor?: string;
  /** Solid fill, `#RRGGBB`. */
  fill?: string;
  border?: CellBorder;
  /** Typeface from the cell style. */
  fontFamily?: string;
};

export type SheetCell = {
  text: string;
  colspan: number;
  rowspan: number;
  covered: boolean;
  /** True when the cell style asks for wrap. Missing means the text does not wrap. */
  wrap?: boolean;
  align?: OfficeAlign;
  /** `top`, `center`, or `bottom` when the file sets a vertical alignment. */
  valign?: "top" | "center" | "bottom";
  /** `red` when the number format paints the text red. */
  color?: string;
  /** Left-aligned text paints across empty cells to the right. */
  spill?: boolean;
  /** Index into the sheet `styles` table. */
  style?: number;
};

export type SheetPreview = {
  name: string;
  colWidthsPx: number[];
  /** One CSS pixel height per displayed row. */
  rowHeightsPx?: number[];
  styles?: CellStyle[];
  rows: SheetCell[][];
  /** The sheet could not be read. An empty grid is not an empty sheet. */
  readError?: boolean;
};

export type OfficePreview = {
  kind: "docx" | "xlsx";
  partial: boolean;
  notice: string | null;
  /** Shown when rows, columns, or blocks were cut off. */
  limitNotice?: string | null;
  blocks: DocBlock[];
  sheets: SheetPreview[];
  /** Word sheets. Absent for Excel and for older layout payloads. */
  pages?: DocPage[];
};

export function fileExt(path: string): string {
  const base = path.replace(/\\/g, "/").split("/").pop() ?? "";
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) return "";
  return base.slice(dot + 1).toLowerCase();
}

/** Label for opening the file in the OS default app. */
export function officeAppLabel(path: string): "Wordで開く" | "Excelで開く" | null {
  const ext = fileExt(path);
  if (ext === "docx") return "Wordで開く";
  if (ext === "xlsx") return "Excelで開く";
  return null;
}

export function isIndexedHtmlPath(path: string): boolean {
  const ext = fileExt(path);
  return ext === "html" || ext === "htm";
}

/** Sheet that contains this search hit. Page numbers from the index are 1-based. */
export function sheetIndexForUnit(
  doc: OfficePreview,
  unit: { page?: number | null; previewText?: string } | null | undefined,
): number {
  if (doc.kind !== "xlsx" || !unit || doc.sheets.length === 0) return 0;
  const text = unit.previewText ?? "";
  let best = -1;
  let bestLen = 0;
  doc.sheets.forEach((sheet, index) => {
    const name = sheet.name.trim();
    if (name && text.includes(name) && name.length > bestLen) {
      best = index;
      bestLen = name.length;
    }
  });
  if (best >= 0) return best;
  const page = unit.page;
  if (page != null && page >= 1 && page <= doc.sheets.length) return page - 1;
  return 0;
}

export function officePreviewHasBody(doc: OfficePreview | null | undefined): boolean {
  if (!doc) return false;
  if (doc.kind === "xlsx") return doc.sheets.length > 0;
  return doc.blocks.length > 0;
}
