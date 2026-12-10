import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { OfficeLayout } from "./OfficeLayout";
import type { OfficePreview } from "./officePreview";

afterEach(() => {
  cleanup();
});

const word: OfficePreview = {
  kind: "docx",
  partial: true,
  notice: "一部の要素は表示されません",
  blocks: [
    {
      type: "paragraph",
      heading: 1,
      align: "center",
      runs: [{ text: "表題", bold: true, italic: true, fontSizePt: 14 }],
    },
    { type: "pageBreak" },
    {
      type: "paragraph",
      heading: 0,
      align: "right",
      runs: [{ text: "右寄せ", bold: false, italic: false }],
    },
    {
      type: "table",
      rows: [
        {
          cells: [
            {
              blocks: [
                {
                  type: "paragraph",
                  heading: 0,
                  align: "left",
                  runs: [{ text: "縦", bold: false, italic: false }],
                },
              ],
              colspan: 1,
              rowspan: 2,
            },
            {
              blocks: [
                {
                  type: "paragraph",
                  heading: 0,
                  align: "left",
                  runs: [{ text: "横", bold: false, italic: false }],
                },
              ],
              colspan: 2,
              rowspan: 1,
            },
          ],
        },
      ],
    },
  ],
  sheets: [],
};

const book: OfficePreview = {
  kind: "xlsx",
  partial: false,
  notice: null,
  blocks: [],
  sheets: [
    {
      name: "一覧",
      colWidthsPx: [160, 80],
      rows: [
        [
          { text: "項目", colspan: 2, rowspan: 1, covered: false },
          { text: "", colspan: 1, rowspan: 1, covered: true },
        ],
        [
          { text: "手数料", colspan: 1, rowspan: 1, covered: false },
          { text: "1500", colspan: 1, rowspan: 1, covered: false },
        ],
      ],
    },
    {
      name: "別紙",
      colWidthsPx: [80],
      rows: [[{ text: "備考", colspan: 1, rowspan: 1, covered: false }]],
    },
  ],
};

describe("office layout preview", () => {
  it("renders a Word-like page and the partial notice", () => {
    render(<OfficeLayout doc={word} query="" />);
    expect(screen.getByText("一部の要素は表示されません")).toBeTruthy();
    const title = screen.getByText("表題");
    expect(title.closest("p")?.className).toContain("office-h1");
    expect(title.closest("p")?.className).toContain("office-align-center");
    expect(title.closest("span")?.className).toContain("office-bold");
    expect(title.closest("span")?.className).toContain("office-italic");
    expect(screen.getByText("改ページ")).toBeTruthy();
    expect(screen.getByText("右寄せ").closest("p")?.className).toContain("office-align-right");
    const merged = screen.getByText("横").closest("td");
    expect(merged?.getAttribute("colspan")).toBe("2");
    expect(screen.getByText("縦").closest("td")?.getAttribute("rowspan")).toBe("2");
  });

  it("switches Excel sheets and keeps a merged cell", () => {
    render(<OfficeLayout doc={book} query="" />);
    expect(screen.getByRole("tab", { name: "一覧" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    expect(screen.getByText("項目").closest("td")?.getAttribute("colspan")).toBe("2");
    expect(screen.queryByText("金額")).toBeNull();
    fireEvent.click(screen.getByRole("tab", { name: "別紙" }));
    expect(screen.getByText("備考")).toBeTruthy();
    expect(screen.queryByText("手数料")).toBeNull();
  });
});
