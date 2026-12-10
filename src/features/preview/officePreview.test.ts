import { describe, expect, it } from "vitest";
import { fileExt, isIndexedHtmlPath, officeAppLabel, officePreviewHasBody } from "./officePreview";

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
});
