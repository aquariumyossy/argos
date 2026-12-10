import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";
import type { OfficePreview } from "./officePreview";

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

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string) => {
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      return {
        units: [
          {
            id: "u1",
            title: "契約",
            snippet: "",
            path: "C:/docs/契約.docx",
            score: 1,
            source: "local",
            previewText: "プレーンな抜粋",
          },
        ],
        excerpt: true,
        matchIds: ["u1"],
      };
    }
    if (cmd === "office_layout_preview") return word;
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

afterEach(() => {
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
