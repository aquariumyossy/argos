import { describe, expect, it } from "vitest";
import {
  fileExt,
  isIndexedHtmlPath,
  officeAppLabel,
  officePreviewHasBody,
  sheetIndexForUnit,
} from "./officePreview";

describe("office preview routing", () => {
  it("labels Word and Excel and leaves other files unlabeled", () => {
    expect(officeAppLabel("C:\\docs\\契約.DOCX")).toBe("Wordで開く");
    expect(officeAppLabel("/tmp/一覧.xlsx")).toBe("Excelで開く");
    expect(officeAppLabel("C:\\docs\\memo.html")).toBeNull();
    expect(officeAppLabel("memo.doc")).toBeNull();
  });

  it("treats html and htm as indexed preview files", () => {
    expect(isIndexedHtmlPath("C:\\docs\\メモ.HTML")).toBe(true);
    expect(isIndexedHtmlPath("page.htm")).toBe(true);
    expect(isIndexedHtmlPath("page.docx")).toBe(false);
    expect(fileExt("a.b.XLSX")).toBe("xlsx");
  });

  it("keeps an empty document on the text preview", () => {
    expect(
      officePreviewHasBody({
        kind: "docx",
        partial: true,
        notice: "一部の要素は表示されません",
        blocks: [],
        sheets: [],
      }),
    ).toBe(false);
    expect(
      officePreviewHasBody({
        kind: "xlsx",
        partial: false,
        notice: null,
        blocks: [],
        sheets: [{ name: "一覧", colWidthsPx: [], rows: [] }],
      }),
    ).toBe(true);
  });

  it("opens the sheet named in the hit, then the page number", () => {
    const doc = {
      kind: "xlsx" as const,
      partial: false,
      notice: null,
      blocks: [],
      sheets: [
        { name: "一覧", colWidthsPx: [], rows: [] },
        { name: "別紙", colWidthsPx: [], rows: [] },
      ],
    };
    expect(sheetIndexForUnit(doc, { previewText: "別紙\n備考", page: 1 })).toBe(1);
    expect(sheetIndexForUnit(doc, { previewText: "途中の行", page: 2 })).toBe(1);
    expect(sheetIndexForUnit(doc, { previewText: "", page: 1 })).toBe(0);
  });
});
