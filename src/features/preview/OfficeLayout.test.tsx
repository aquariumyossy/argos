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
});
