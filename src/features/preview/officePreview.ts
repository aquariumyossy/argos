export type OfficeAlign = "left" | "center" | "right" | "justify";

export type TextRun = {
  text: string;
  bold: boolean;
  italic: boolean;
  fontSizePt?: number;
};

export type DocBlock =
  | {
      type: "paragraph";
      heading: number;
      align: OfficeAlign;
      runs: TextRun[];
    }
  | {
      type: "table";
      rows: { cells: TableCell[] }[];
    }
  | { type: "pageBreak" };

export type TableCell = {
  blocks: DocBlock[];
  colspan: number;
  rowspan: number;
};

export type SheetCell = {
  text: string;
  colspan: number;
  rowspan: number;
  covered: boolean;
};

export type SheetPreview = {
  name: string;
  colWidthsPx: number[];
  rows: SheetCell[][];
};

export type OfficePreview = {
  kind: "docx" | "xlsx";
  partial: boolean;
  notice: string | null;
  blocks: DocBlock[];
  sheets: SheetPreview[];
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

export function officePreviewHasBody(doc: OfficePreview | null | undefined): boolean {
  if (!doc) return false;
  if (doc.kind === "xlsx") return doc.sheets.length > 0;
  return doc.blocks.length > 0;
}
