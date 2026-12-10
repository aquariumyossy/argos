import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";
import type { OfficePreview } from "./officePreview";

const gate = vi.hoisted(() => ({
  office: null as null | Promise<OfficePreview>,
}));

const word: OfficePreview = {
  kind: "docx",
  partial: true,
  notice: "一部の要素は表示されません",
  blocks: [
    {
      type: "paragraph",
      heading: 1,
      align: "left",
      runs: [{ text: "契約書", bold: true, italic: false }],
    },
  ],
  sheets: [],
};

const shortBook: OfficePreview = {
  kind: "xlsx",
  partial: false,
  notice: null,
  blocks: [],
  sheets: [
    {
      name: "一覧",
      colWidthsPx: [80, 80, 80],
      rows: [
        [
          { text: "手数料", colspan: 1, rowspan: 1, covered: false },
          { text: "令和5年", colspan: 1, rowspan: 1, covered: false },
          { text: "摘要", colspan: 1, rowspan: 1, covered: false },
        ],
      ],
    },
  ],
};

const book: OfficePreview = {
  kind: "xlsx",
  partial: false,
  notice: null,
  limitNotice: "先頭の2000行のみ表示しています",
  blocks: [],
  sheets: [
    {
      name: "一覧",
      colWidthsPx: [80],
      rows: [[{ text: "項目", colspan: 1, rowspan: 1, covered: false }]],
    },
    {
      name: "別紙",
      colWidthsPx: [80],
      rows: [[{ text: "備考", colspan: 1, rowspan: 1, covered: false }]],
    },
  ],
};

function unit(id: string, path: string, previewText: string, page?: number) {
  return {
    id,
    title: "文書",
    snippet: "",
    path,
    score: 1,
    source: "local",
    previewText,
    page,
  };
}

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string, args?: { path?: string }) => {
    const path = args?.path ?? "";
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      if (path.endsWith("遅い.docx")) {
        return {
          units: [
            unit(
              "late",
              path,
              "記\n前文の説明がここに続きます\n本契約の解除条件は書面で通知します",
            ),
          ],
          excerpt: false,
          matchIds: ["late"],
        };
      }
      if (path.endsWith("短い.xlsx")) {
        return {
          units: [
            unit("c1", path, "一覧\n手数料"),
            unit("c2", path, "一覧\n令和5年"),
            unit("c3", path, "一覧\n摘要"),
          ],
          excerpt: false,
          matchIds: ["c1", "c2", "c3"],
        };
      }
      if (path.endsWith(".xlsx")) {
        return {
          units: [
            unit("s1", path, "一覧\n項目", 1),
            unit("s2", path, "別紙\n備考", 2),
          ],
          excerpt: false,
          matchIds: ["s1", "s2"],
        };
      }
      if (path.endsWith(".html")) {
        return {
          units: [unit("h1", path, "HTMLの本文")],
          excerpt: false,
          matchIds: ["h1"],
        };
      }
      return {
        units: [unit("u1", path, "プレーンな抜粋")],
        excerpt: true,
        matchIds: ["u1"],
      };
    }
    if (cmd === "office_layout_preview") {
      if (path.endsWith("遅い.docx") && gate.office) return gate.office;
      if (path.endsWith("短い.xlsx")) return shortBook;
      return path.endsWith(".xlsx") ? book : word;
    }
    if (cmd === "register_indexed_html_preview") return { token: "tok en" };
    return null;
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    setTitle: async () => {},
  }),
}));

beforeEach(() => {
  Element.prototype.scrollIntoView = () => {};
});

const lateWord: OfficePreview = {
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
      runs: [{ text: "前文の説明がここに続きます", bold: false, italic: false }],
    },
    {
      type: "paragraph",
      heading: 0,
      align: "left",
      runs: [{ text: "本契約の解除条件は書面で通知します", bold: false, italic: false }],
    },
  ],
  sheets: [],
};

afterEach(() => {
  gate.office = null;
  cleanup();
});

describe("rendered preview for indexed files", () => {
  it("draws a Word layout and a button that opens the file", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/契約.docx",
          title: "契約",
          query: "契約",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "Wordで開く" })).toBeTruthy();
    const heading = await screen.findByText(
      (_, node) =>
        node?.classList.contains("office-h1") === true && node.textContent === "契約書",
    );
    expect(heading).toBeTruthy();
    expect(screen.getByText("一部の要素は表示されません")).toBeTruthy();
    expect(screen.queryByText("プレーンな抜粋")).toBeNull();
    expect(screen.queryByText("長いファイルのため、マッチ周辺の抜粋です")).toBeNull();
    expect(screen.queryByRole("button", { name: "次のマッチ" })).toBeNull();
    expect(screen.getByText("Esc で閉じる")).toBeTruthy();
  });

  it("embeds indexed HTML through the sandboxed preview token", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/メモ.html",
          title: "メモ",
          query: "",
        }}
      />,
    );
    const frame = await screen.findByTitle("HTMLのプレビュー");
    expect(frame.getAttribute("src")).toBe(
      "htmlpreview://localhost/shell?token=tok%20en",
    );
    expect(screen.getByText("外部の画像・スタイル・スクリプトは読み込みません")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Wordで開く" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Excelで開く" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "テキストで表示" }));
    expect(await screen.findByText("HTMLの本文")).toBeTruthy();
    expect(screen.queryByTitle("HTMLのプレビュー")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "HTMLで表示" }));
    expect(await screen.findByTitle("HTMLのプレビュー")).toBeTruthy();
  });

  it("moves between Excel hits and can fall back to the text view", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/表.xlsx",
          title: "表",
          query: "項目 備考",
        }}
      />,
    );
    expect(await screen.findByRole("tab", { name: "一覧" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "一覧" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    expect(screen.getByText("先頭の2000行のみ表示しています")).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: "次のマッチ" }));
    expect(screen.getByRole("tab", { name: "別紙" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    expect(screen.getAllByText("備考").length).toBeGreaterThan(0);
    expect(screen.getByText("←→ マッチへ移動 · Esc で閉じる")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "テキストで表示" }));
    expect(await screen.findByText(/別紙/)).toBeTruthy();
    expect(screen.queryByRole("tab", { name: "別紙" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "レイアウトで表示" }));
    expect(await screen.findByRole("tab", { name: "別紙" })).toBeTruthy();
  });

  it("stays on the layout when a sheet tab has no hit", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/表.xlsx",
          title: "表",
          query: "項目",
        }}
      />,
    );
    expect(await screen.findByRole("tab", { name: "一覧" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "一覧" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    fireEvent.click(screen.getByRole("tab", { name: "別紙" }));
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: "別紙" }).getAttribute("aria-selected")).toBe(
        "true",
      );
    });
    expect(screen.getByText("備考")).toBeTruthy();
    expect(screen.getByRole("button", { name: "テキストで表示" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "レイアウトで表示" })).toBeNull();
  });

  it("moves next and previous between short Excel cells", async () => {
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function () {
      scrolled.push(this);
    };
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/短い.xlsx",
          title: "表",
          query: "手数料 令和5年 摘要",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "次のマッチ" })).toBeTruthy();
    const last = () => scrolled[scrolled.length - 1];
    await waitFor(() => {
      expect(last()?.textContent).toBe("手数料");
    });
    fireEvent.click(screen.getByRole("button", { name: "次のマッチ" }));
    await waitFor(() => {
      expect(last()?.textContent).toBe("令和5年");
    });
    fireEvent.click(screen.getByRole("button", { name: "次のマッチ" }));
    await waitFor(() => {
      expect(last()?.textContent).toBe("摘要");
    });
    fireEvent.click(screen.getByRole("button", { name: "前のマッチ" }));
    await waitFor(() => {
      expect(last()?.textContent).toBe("令和5年");
    });
    expect(screen.queryByText("プレーンな抜粋")).toBeNull();
  });

  it("scrolls to the hit after the office layout arrives", async () => {
    let resolveOffice: (doc: OfficePreview) => void = () => {};
    gate.office = new Promise((resolve) => {
      resolveOffice = resolve;
    });
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function () {
      scrolled.push(this);
    };
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.docx",
          title: "契約",
          query: "解除",
        }}
      />,
    );
    expect(await screen.findByText("読み込み中…")).toBeTruthy();
    await act(async () => {
      await Promise.resolve();
    });
    expect(scrolled).toEqual([]);
    resolveOffice(lateWord);
    const hit = await screen.findByText(
      (_, node) =>
        node?.tagName === "P" &&
        node.textContent === "本契約の解除条件は書面で通知します",
    );
    await waitFor(() => {
      expect(hit.getAttribute("data-preview-unit")).toBe("late");
      expect(scrolled.some((el) => el === hit)).toBe(true);
    });
  });

  it("keeps a remote hit on the text excerpt", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/契約.docx",
          title: "契約",
          source: "remote",
          query: "",
          fallbackBody: "抜粋だけ",
        }}
      />,
    );
    expect(await screen.findByText("抜粋だけ")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Wordで開く" })).toBeNull();
    expect(screen.getByText("リモートのため抜粋のみ")).toBeTruthy();
  });
});
