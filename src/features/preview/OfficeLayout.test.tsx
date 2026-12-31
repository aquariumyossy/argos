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
    expect(screen.getByText("右寄せ").closest("p")?.getAttribute("style")).toBeNull();
    const merged = screen.getByText("横").closest("td");
    expect(merged?.getAttribute("colspan")).toBe("2");
    expect(screen.getByText("縦").closest("td")?.getAttribute("rowspan")).toBe("2");
  });

  it("renders typeface, underline, column widths, and page size", () => {
    const doc: OfficePreview = {
      kind: "docx",
      partial: false,
      notice: null,
      blocks: [
        {
          type: "paragraph",
          heading: 0,
          align: "justify",
          runs: [
            {
              text: "第1　当事者",
              bold: false,
              italic: false,
              fontSizePt: 12,
              fontFamily: "游明朝",
              underline: true,
            },
          ],
        },
        {
          type: "table",
          borders: false,
          colWidthsPx: [120, 240],
          rows: [
            {
              cells: [
                {
                  blocks: [
                    {
                      type: "paragraph",
                      heading: 0,
                      align: "left",
                      runs: [{ text: "品目", bold: true, italic: false }],
                    },
                  ],
                  colspan: 1,
                  rowspan: 1,
                },
              ],
            },
          ],
        },
      ],
      sheets: [],
      pages: [
        {
          widthPx: 794,
          heightPx: 1123,
          marginTopPx: 96,
          marginRightPx: 96,
          marginBottomPx: 96,
          marginLeftPx: 96,
          blockIndices: [0, 1],
        },
      ],
    };
    render(<OfficeLayout doc={doc} query="" />);
    const body = screen.getByText(/当事者/);
    expect(body.className).toContain("office-underline");
    expect(body.getAttribute("style")).toContain("12pt");
    expect(body.getAttribute("style")).toContain("游明朝");
    expect(body.closest("p")?.className).toContain("office-align-justify");
    const table = screen.getByText("品目").closest("table");
    expect(table?.className).toContain("office-table-plain");
    expect(table?.querySelector("col")?.getAttribute("style")).toContain("120px");
    expect(document.querySelector(".office-page")?.getAttribute("style")).toContain("794px");
  });

  it("starts a left-aligned sender block at its paragraph indent", () => {
    const doc: OfficePreview = {
      kind: "docx",
      partial: false,
      notice: null,
      blocks: [
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [{ text: "本文の段落です。", bold: false, italic: false }],
        },
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          indentLeftPx: 280,
          runs: [{ text: "東京都〇〇区", bold: false, italic: false }],
        },
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          indentLeftPx: 280,
          runs: [{ text: "弁護士 甲", bold: false, italic: false }],
        },
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          indentLeftPx: 28,
          indentRightPx: 48,
          textIndentPx: -14,
          runs: [{ text: "ぶら下げ", bold: false, italic: false }],
        },
      ],
      sheets: [],
    };
    render(<OfficeLayout doc={doc} query="" />);
    const body = screen.getByText("本文の段落です。").closest("p");
    expect(body?.className).not.toContain("office-align-right");
    expect(body?.getAttribute("style")).toBeNull();
    const address = screen.getByText("東京都〇〇区").closest("p");
    expect(address?.className).not.toContain("office-align-right");
    expect(address?.getAttribute("style")).toContain("margin-left: min(280px, 100%)");
    const signer = screen.getByText("弁護士 甲").closest("p");
    expect(signer?.getAttribute("style")).toContain("margin-left: min(280px, 100%)");
    const hanging = screen.getByText("ぶら下げ").closest("p");
    expect(hanging?.getAttribute("style")).toContain("margin-left: min(28px, 100%)");
    expect(hanging?.getAttribute("style")).toContain("margin-right: min(48px, 100%)");
    expect(hanging?.getAttribute("style")).toContain("text-indent: max(-14px, -100%)");
  });

  it("reads the camelCase indent keys emitted by the preview backend", () => {
    const doc = JSON.parse(`{
      "kind": "docx",
      "partial": false,
      "notice": null,
      "blocks": [
        {
          "type": "paragraph",
          "heading": 0,
          "align": "left",
          "runs": [{ "text": "東京都〇〇区", "bold": false, "italic": false }],
          "indentLeftPx": 280
        },
        {
          "type": "paragraph",
          "heading": 0,
          "align": "left",
          "runs": [{ "text": "弁護士 甲", "bold": false, "italic": false }],
          "indentLeftPx": 280,
          "indentRightPx": 24,
          "textIndentPx": -14
        }
      ],
      "sheets": []
    }`) as OfficePreview;
    render(<OfficeLayout doc={doc} query="" />);
    const address = screen.getByText("東京都〇〇区").closest("p");
    expect(address?.className).not.toContain("office-align-right");
    expect(address?.getAttribute("style")).toContain("margin-left: min(280px, 100%)");
    const signer = screen.getByText("弁護士 甲").closest("p");
    expect(signer?.getAttribute("style")).toContain("margin-left: min(280px, 100%)");
    expect(signer?.getAttribute("style")).toContain("margin-right: min(24px, 100%)");
    expect(signer?.getAttribute("style")).toContain("text-indent: max(-14px, -100%)");
  });

  it("paints Excel column width, bold, fill, border, alignment, wrap and a merge", () => {
    const formatted: OfficePreview = {
      kind: "xlsx",
      partial: false,
      notice: null,
      blocks: [],
      sheets: [
        {
          name: "売上",
          colWidthsPx: [180, 90],
          rowHeightsPx: [40, 20],
          styles: [
            {
              bold: true,
              fill: "#FFF2CC",
              fontFamily: "游明朝",
              border: {
                left: { style: "thin", weight: 1, color: "#000000" },
                right: { style: "thin", weight: 1, color: "#000000" },
                top: { style: "thin", weight: 1, color: "#000000" },
                bottom: { style: "thin", weight: 1, color: "#000000" },
              },
            },
          ],
          rows: [
            [
              {
                text: "見出し",
                colspan: 2,
                rowspan: 1,
                covered: false,
                wrap: true,
                align: "center",
                valign: "top",
                style: 0,
              },
              { text: "", colspan: 1, rowspan: 1, covered: true },
            ],
          ],
        },
      ],
    };
    render(<OfficeLayout doc={formatted} query="" />);
    const cell = screen.getByText("見出し").closest("td");
    expect(cell?.getAttribute("colspan")).toBe("2");
    expect(cell?.className).toContain("office-bold");
    expect(cell?.className).toContain("office-cell-wrap");
    expect(cell?.className).toContain("office-align-center");
    expect(cell?.getAttribute("style")).toContain("background-color");
    expect(cell?.getAttribute("style")).toContain("border-top");
    expect(cell?.getAttribute("style")).toContain("vertical-align: top");
    expect(cell?.getAttribute("style")).toContain("游明朝");
    const col = document.querySelector("col");
    expect(col?.getAttribute("style")).toContain("180px");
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

  it("anchors the highlighted passage, not a short label before it", () => {
    const doc: OfficePreview = {
      kind: "docx",
      partial: false,
      notice: null,
      blocks: [
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [{ text: "記", bold: false, italic: false }],
        },
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [{ text: "以上", bold: false, italic: false }],
        },
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [{ text: "前文の説明がここに続きます", bold: false, italic: false }],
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
                      runs: [{ text: "1", bold: false, italic: false }],
                    },
                  ],
                  colspan: 1,
                  rowspan: 1,
                },
                {
                  blocks: [
                    {
                      type: "paragraph",
                      heading: 0,
                      align: "left",
                      runs: [
                        {
                          text: "損害賠償の範囲は契約書に従います",
                          bold: false,
                          italic: false,
                        },
                      ],
                    },
                  ],
                  colspan: 1,
                  rowspan: 1,
                },
              ],
            },
          ],
        },
      ],
      sheets: [],
    };
    const unitText = "記\n以上\n前文の説明がここに続きます\n1\n損害賠償の範囲は契約書に従います";
    render(
      <OfficeLayout
        doc={doc}
        query="損害賠償"
        anchorId="hit-1"
        anchorText={unitText}
      />,
    );
    const anchors = document.querySelectorAll("[data-preview-unit]");
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.textContent).toBe("損害賠償の範囲は契約書に従います");
    expect(anchors[0]?.closest("td")?.textContent).toBe(
      "損害賠償の範囲は契約書に従います",
    );
    expect(screen.getByText("記").closest("[data-preview-unit]")).toBeNull();
  });

  it("anchors a later paragraph when the indexed hit has revision marks", () => {
    const doc: OfficePreview = {
      kind: "docx",
      partial: false,
      notice: null,
      blocks: [
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [
            { text: "表題の清", bold: false, italic: false },
            { text: "算報告書です", bold: false, italic: false },
          ],
        },
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [
            { text: "経過表の清", bold: false, italic: false },
            { text: "算は次のとおり", bold: false, italic: false },
          ],
        },
      ],
      sheets: [],
    };
    render(
      <OfficeLayout
        doc={doc}
        query="清算"
        anchorId="hit-2"
        anchorText="経過表の〔+山田: 清〕算は次のとおり"
      />,
    );
    const anchors = document.querySelectorAll("[data-preview-unit]");
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.getAttribute("data-preview-unit")).toBe("hit-2");
    expect(anchors[0]?.textContent).toBe("経過表の清算は次のとおり");
    const marks = anchors[0]?.querySelectorAll("mark") ?? [];
    expect(Array.from(marks).map((mark) => mark.textContent).join("")).toBe("清算");
    const title = document.querySelector(".office-page p");
    expect(title?.textContent).toBe("表題の清算報告書です");
    expect(title?.hasAttribute("data-preview-unit")).toBe(false);
  });

  const aroundTable: OfficePreview = {
    kind: "docx",
    partial: false,
    notice: null,
    blocks: [
      {
        type: "paragraph",
        heading: 0,
        align: "left",
        runs: [{ text: "前文の説明はここまでです", bold: false, italic: false }],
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
                    runs: [
                      { text: "契約の当事者は甲と乙", bold: false, italic: false },
                    ],
                  },
                ],
                colspan: 1,
                rowspan: 1,
              },
            ],
          },
        ],
      },
      {
        type: "paragraph",
        heading: 0,
        align: "left",
        runs: [
          { text: "本件契約について次のとおり定める。", bold: false, italic: false },
        ],
      },
    ],
    sheets: [],
  };

  it("anchors the paragraph after a table, not the cell", () => {
    render(
      <OfficeLayout
        doc={aroundTable}
        query="契約"
        anchorId="after"
        anchorText="本件契約について次のとおり定める。"
      />,
    );
    const anchors = document.querySelectorAll("[data-preview-unit]");
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.textContent).toBe("本件契約について次のとおり定める。");
    expect(anchors[0]?.closest("td")).toBeNull();
  });

  it("anchors the table cell when a later paragraph also contains the term", () => {
    render(
      <OfficeLayout
        doc={aroundTable}
        query="契約"
        anchorId="cell"
        anchorText="契約の当事者は甲と乙"
      />,
    );
    const anchors = document.querySelectorAll("[data-preview-unit]");
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.textContent).toBe("契約の当事者は甲と乙");
    expect(anchors[0]?.closest("td")).toBeTruthy();
  });

  it("keeps a bracketed note in the body when anchoring", () => {
    const body = "この〔注1〕契約は有効です";
    const doc: OfficePreview = {
      kind: "docx",
      partial: false,
      notice: null,
      blocks: [
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [
            { text: "この〔注1〕契", bold: false, italic: false },
            { text: "約は有効です", bold: false, italic: false },
          ],
        },
      ],
      sheets: [],
    };
    render(
      <OfficeLayout doc={doc} query="契約" anchorId="note" anchorText={body} />,
    );
    const anchors = document.querySelectorAll("[data-preview-unit]");
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.textContent).toBe(body);
  });

  it("anchors a hit whose track changes have no author", () => {
    const clean = "この契約は甲乙間の甲の書面による承諾を要する取引条件を定める。";
    const indexed =
      "この契約は甲乙間の〔- 乙の同意を要する〕〔+ 甲の書面による承諾を要する〕取引条件を定める。";
    const doc: OfficePreview = {
      kind: "docx",
      partial: false,
      notice: null,
      blocks: [
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [
            { text: "この契約は甲乙間の甲の書面による", bold: false, italic: false },
            { text: "承諾を要する取引条件を定める。", bold: false, italic: false },
          ],
        },
      ],
      sheets: [],
    };
    render(
      <OfficeLayout doc={doc} query="承諾" anchorId="anon" anchorText={indexed} />,
    );
    const anchors = document.querySelectorAll("[data-preview-unit]");
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.textContent).toBe(clean);
  });

  it("draws Excel borders, fill, font, and row height from the style table", () => {
    const doc: OfficePreview = {
      kind: "xlsx",
      partial: false,
      notice: null,
      blocks: [],
      sheets: [
        {
          name: "一覧",
          colWidthsPx: [160, 80],
          rowHeightsPx: [40, 20],
          styles: [
            {
              bold: true,
              italic: true,
              underline: true,
              fontSizePt: 18,
              fontColor: "#0000FF",
              fill: "#FFFF00",
              border: {
                left: { style: "thin", weight: 1, color: "#000000" },
                right: { style: "medium", weight: 2, color: "#000000" },
                top: { style: "dashed", weight: 1, color: "#FF0000" },
                bottom: { style: "double", weight: 3, color: "#000000" },
              },
            },
            { border: { left: { style: "dotted", weight: 1, color: "#000000" } } },
          ],
          rows: [
            [
              { text: "見出し", colspan: 1, rowspan: 1, covered: false, style: 0 },
              { text: "点", colspan: 1, rowspan: 1, covered: false, style: 1 },
            ],
            [
              { text: "下", colspan: 1, rowspan: 1, covered: false },
              { text: "", colspan: 1, rowspan: 1, covered: false },
            ],
          ],
        },
      ],
    };
    render(<OfficeLayout doc={doc} query="" />);
    const title = screen.getByText("見出し").closest("td");
    expect(title?.className).toContain("office-bold");
    expect(title?.className).toContain("office-italic");
    expect(title?.className).toContain("office-underline");
    expect(title?.style.fontSize).toBe("18pt");
    expect(title?.style.backgroundColor.replace(/\s/g, "")).toMatch(/ffff00|255,255,0/i);
    expect(title?.style.color.replace(/\s/g, "")).toMatch(/0000ff|0,0,255/i);
    expect(title?.style.borderLeftWidth).toBe("1px");
    expect(title?.style.borderLeftStyle).toBe("solid");
    expect(title?.style.borderRightWidth).toBe("2px");
    expect(title?.style.borderTopStyle).toBe("dashed");
    expect(title?.style.borderBottomStyle).toBe("double");
    expect(title?.style.borderBottomWidth).toBe("3px");
    expect(title?.style.height).toBe("40px");
    expect(title?.closest("tr")?.style.height).toBe("40px");
    expect(screen.getByText("点").closest("td")?.style.borderLeftStyle).toBe("dotted");
    const cols = document.querySelectorAll("col");
    expect(cols[0]?.getAttribute("style")).toContain("160px");
    expect(cols[1]?.getAttribute("style")).toContain("80px");
    expect(screen.getByText("下").closest("tr")?.style.height).toBe("20px");
  });

  it("anchors a page-2 paragraph when the indexed hit has revision marks", () => {
    const clean = "二枚目の解除条件は書面で通知します";
    const indexed = "〔- 旧条件〕〔+著者: 二枚目の解除条件は書面で通知します〕";
    const doc: OfficePreview = {
      kind: "docx",
      partial: false,
      notice: null,
      blocks: [
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [{ text: "前書き", bold: false, italic: false }],
        },
        {
          type: "paragraph",
          heading: 0,
          align: "left",
          runs: [{ text: clean, bold: false, italic: false }],
        },
      ],
      sheets: [],
      pages: [
        {
          widthPx: 400,
          heightPx: 300,
          marginTopPx: 24,
          marginRightPx: 24,
          marginBottomPx: 24,
          marginLeftPx: 24,
          blockIndices: [0],
        },
        {
          widthPx: 480,
          heightPx: 320,
          marginTopPx: 20,
          marginRightPx: 20,
          marginBottomPx: 20,
          marginLeftPx: 20,
          blockIndices: [1],
        },
      ],
    };
    render(
      <OfficeLayout doc={doc} query="解除" anchorId="hit-2" anchorText={indexed} />,
    );
    const pages = document.querySelectorAll(".office-sheet-stack .office-page");
    expect(pages).toHaveLength(2);
    const anchors = document.querySelectorAll("[data-preview-unit]");
    expect(anchors).toHaveLength(1);
    expect(anchors[0]?.getAttribute("data-preview-unit")).toBe("hit-2");
    expect(anchors[0]?.textContent).toBe(clean);
    expect(anchors[0]?.querySelector("mark")?.textContent).toBe("解除");
    expect(pages[1]?.contains(anchors[0] ?? null)).toBe(true);
    expect(pages[0]?.querySelector("[data-preview-unit]")).toBeNull();
    expect(screen.queryByText("改ページ")).toBeNull();
  });
});
