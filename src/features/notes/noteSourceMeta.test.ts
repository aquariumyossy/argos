import { describe, expect, it } from "vitest";
import {
  noteSourceExcerptHead,
  noteSourceHoverTitle,
  noteSourcePlaceText,
} from "./noteSourceMeta";

describe("noteSourcePlaceText", () => {
  it("shows a PDF page and a unit label when both are known", () => {
    expect(noteSourcePlaceText({ label: "第3条", page: 2, path: "C:\\docs\\a.pdf" })).toBe(
      "第3条 · p.2",
    );
  });

  it("shows only the PDF page or only the label when the other is missing", () => {
    expect(noteSourcePlaceText({ page: 4, path: "scan.PDF" })).toBe("p.4");
    expect(noteSourcePlaceText({ label: "第12条" })).toBe("第12条");
  });

  it("does not show a page number for Word, Excel, or mail sources", () => {
    expect(noteSourcePlaceText({ label: "第3条", page: 2, path: "C:\\docs\\a.docx" })).toBe(
      "第3条",
    );
    expect(noteSourcePlaceText({ page: 1, path: "C:\\docs\\sheet.xlsx" })).toBe("");
    expect(noteSourcePlaceText({ label: "本文", page: 1, path: "outlook:mail-1" })).toBe("本文");
  });

  it("does not repeat a page that the label already names", () => {
    expect(noteSourcePlaceText({ label: "p.3", page: 3, path: "a.pdf" })).toBe("p.3");
    expect(noteSourcePlaceText({ label: "3ページ", page: 3, path: "a.pdf" })).toBe("3ページ");
    expect(noteSourcePlaceText({ label: "3頁", page: 3, path: "a.pdf" })).toBe("3頁");
  });

  it("does not treat p.10 as already naming page 1", () => {
    expect(noteSourcePlaceText({ label: "p.10", page: 1, path: "a.pdf" })).toBe("p.10 · p.1");
  });

  it("rejects a page that is not positive", () => {
    expect(noteSourcePlaceText({ label: "第3条", page: 0, path: "a.pdf" })).toBe("第3条");
    expect(noteSourcePlaceText({ page: -1, path: "a.pdf" })).toBe("");
  });

  it("keeps an article label even when the page number is the same digit", () => {
    expect(noteSourcePlaceText({ label: "第3条", page: 3, path: "a.pdf" })).toBe("第3条 · p.3");
  });

  it("returns empty when neither page nor label is known", () => {
    expect(noteSourcePlaceText({})).toBe("");
    expect(noteSourcePlaceText({ label: "  ", page: null })).toBe("");
  });
});

describe("noteSourceExcerptHead", () => {
  it("returns the start of the excerpt on one line", () => {
    expect(noteSourceExcerptHead("  第一条\n本文の続きです。  ")).toBe("第一条 本文の続きです。");
  });

  it("cuts a long excerpt and marks the rest", () => {
    const body = "あ".repeat(90);
    expect(noteSourceExcerptHead(body)).toBe(`${"あ".repeat(80)}…`);
  });

  it("returns empty when there is no body", () => {
    expect(noteSourceExcerptHead("   ")).toBe("");
  });
});

describe("noteSourceHoverTitle", () => {
  it("prefers the excerpt head over the open hint", () => {
    expect(noteSourceHoverTitle({ body: "抜粋の先頭です", web: false })).toBe("抜粋の先頭です");
  });

  it("falls back to the open hint when there is no excerpt", () => {
    expect(noteSourceHoverTitle({ body: "", web: true })).toBe("ページを開く");
    expect(noteSourceHoverTitle({ body: "", web: false })).toBe("プレビュー");
  });
});
