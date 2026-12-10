import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";

let markdownGate: ((doc: { text: string; tooLarge: boolean }) => void) | null = null;

function setUserAgent(value: string) {
  Object.defineProperty(navigator, "userAgent", {
    value,
    configurable: true,
  });
}

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string, args?: { path?: string }) => {
    const path = args?.path ?? "";
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      const text = path.endsWith("空.pdf") ? "" : "損害賠償の定め。";
      return {
        units: [
          {
            id: "u1",
            title: "文書",
            snippet: "損害賠償",
            path,
            score: 1,
            source: "local",
            previewText: text,
            page: 1,
            unitLabel: "損害賠償の定め。",
          },
        ],
        excerpt: true,
        matchIds: ["u1"],
      };
    }
    if (cmd === "read_indexed_markdown") {
      if (path.endsWith("大きい.md")) return { text: "", tooLarge: true };
      if (path.endsWith("遅い.md")) {
        return new Promise<{ text: string; tooLarge: boolean }>((resolve) => {
          markdownGate = resolve;
        });
      }
      return { text: "# 見出し\n\n損害賠償の定め。", tooLarge: false };
    }
    if (cmd === "pdf_preview_close") return null;
    if (cmd === "pdf_preview_info") {
      return { pageCount: 1, pages: [{ width: 200, height: 280 }] };
    }
    if (cmd === "pdf_preview_page") {
      return { mime: "image/jpeg", dataUrl: "data:image/jpeg;base64,AA==" };
    }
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

afterEach(() => {
  cleanup();
});

describe("markdown and pdf preview", () => {
  it("renders a local markdown file as one page", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/メモ.md",
          title: "メモ",
          query: "損害",
        }}
      />,
    );
    const page = await screen.findByText("見出し");
    expect(page.closest("[data-markdown-page]")).toBeTruthy();
    expect(document.querySelector(".preview-unit")).toBeNull();
    expect(document.querySelector(".preview-unit-label")).toBeNull();
    expect(screen.queryByText("長いファイルのため、マッチ周辺の抜粋です")).toBeNull();
  });

  it("keeps chunks when the markdown file is too large or remote", async () => {
    const { unmount } = render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/大きい.md",
          title: "大きい",
          query: "",
        }}
      />,
    );
    expect(await screen.findByText("長いファイルのため、マッチ周辺の抜粋です")).toBeTruthy();
    expect(document.querySelector(".preview-unit")).toBeTruthy();
    expect(document.querySelector("[data-markdown-page]")).toBeNull();
    unmount();
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/メモ.md",
          title: "メモ",
          source: "remote",
          query: "",
          fallbackBody: "抜粋だけ",
        }}
      />,
    );
    expect(await screen.findByText("抜粋だけ")).toBeTruthy();
    expect(document.querySelector("[data-markdown-page]")).toBeNull();
  });

  it("applies highlights after the markdown text arrives", async () => {
    const highlights = { set: vi.fn(), delete: vi.fn() };
    const css = CSS as unknown as { highlights?: typeof highlights };
    const previous = css.highlights;
    css.highlights = highlights;
    const previousHighlight = globalThis.Highlight;
    globalThis.Highlight = function Highlight(this: unknown) {
      return this;
    } as unknown as typeof Highlight;
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.md",
          title: "遅い",
          query: "損害",
        }}
      />,
    );
    expect(document.querySelector("[data-markdown-page]")).toBeNull();
    markdownGate?.({ text: "# 見出し\n\n損害賠償の定め。", tooLarge: false });
    expect(await screen.findByText("見出し")).toBeTruthy();
    expect(highlights.set).toHaveBeenCalled();
    css.highlights = previous;
    globalThis.Highlight = previousHighlight;
  });

  it("offers page images for a text PDF and stacks them for a scan", async () => {
    setUserAgent("Windows");
    const { unmount } = render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/契約.pdf",
          title: "契約",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
    expect(document.querySelector(".preview-unit .preview-body")?.textContent).toContain(
      "損害賠償",
    );
    fireEvent.click(screen.getByRole("button", { name: "ページ画像で表示" }));
    expect(await screen.findByText("1 / 1")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "文字で表示" }));
    expect(document.querySelector(".preview-unit .preview-body")?.textContent).toContain(
      "損害賠償",
    );
    unmount();
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/空.pdf",
          title: "空",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "文字で表示" })).toBeTruthy();
    expect(await screen.findByText("1 / 1")).toBeTruthy();
    expect(screen.queryByText("本文を表示できませんでした")).toBeNull();
  });

  it("does not offer page images outside Windows", async () => {
    setUserAgent("Linux");
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/空.pdf",
          title: "空",
          query: "",
        }}
      />,
    );
    expect(await screen.findByText("本文を表示できませんでした")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "ページ画像で表示" })).toBeNull();
    expect(screen.queryByText("PDFのページ画像は Windows のみです。")).toBeNull();
  });
});
