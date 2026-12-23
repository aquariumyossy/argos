import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";

let markdownGate: ((doc: { text: string; tooLarge: boolean }) => void) | null = null;
const originalScrollIntoView = Element.prototype.scrollIntoView;

type PdfInfo = {
  pageCount: number;
  pages: { width: number; height: number }[];
};
type PageImage = { mime: string; dataUrl: string };
type PdfInfoWaiter = {
  resolve: (info: PdfInfo) => void;
  reject: (err?: unknown) => void;
  info: PdfInfo;
};

const pdfInfoWaiters: PdfInfoWaiter[] = [];
const pdfPageWaiters: Array<(img: PageImage) => void> = [];
const PAGE_IMAGE: PageImage = {
  mime: "image/jpeg",
  dataUrl: "data:image/jpeg;base64,AA==",
};

function armPdfInfo(
  info: PdfInfo,
  resolve: (info: PdfInfo) => void,
  reject: (err?: unknown) => void,
) {
  pdfInfoWaiters.push({ resolve, reject, info });
}

function armPdfPage(resolve: (img: PageImage) => void) {
  pdfPageWaiters.push(resolve);
}

async function releaseArmedPdfInfo() {
  await waitFor(() => {
    expect(pdfInfoWaiters.length).toBeGreaterThan(0);
  });
  await act(async () => {
    const next = pdfInfoWaiters.shift();
    next?.resolve(next.info);
  });
}

async function rejectArmedPdfInfo() {
  await waitFor(() => {
    expect(pdfInfoWaiters.length).toBeGreaterThan(0);
  });
  await act(async () => {
    const next = pdfInfoWaiters.shift();
    next?.reject(new Error("PDF を読めません"));
  });
}

async function finishPdfPageLoad(label: string) {
  await waitFor(() => {
    if (screen.queryByText(label)) return;
    expect(pdfPageWaiters.length).toBeGreaterThan(0);
  });
  if (!screen.queryByText(label)) {
    await act(async () => {
      while (pdfPageWaiters.length > 0) {
        pdfPageWaiters.shift()?.(PAGE_IMAGE);
      }
    });
  }
  expect(await screen.findByText(label)).toBeTruthy();
}

function setUserAgent(value: string) {
  Object.defineProperty(navigator, "userAgent", {
    value,
    configurable: true,
  });
}

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string, args?: { path?: string; source?: string }) => {
    const path = args?.path ?? "";
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      if (args?.source === "remote") {
        throw new Error(
          "REMOTE_PREVIEW_UNSUPPORTED:ホストを更新するとファイル全体のプレビューが使えます",
        );
      }
      if (path.endsWith("複数.pdf")) {
        const hit = (
          id: string,
          page: number,
          body: string,
        ) => ({
          id,
          title: "文書",
          snippet: body,
          path,
          score: 1,
          source: "local",
          previewText: body,
          page,
          unitLabel: `${page}ページ`,
        });
        return {
          units: [
            hit("h1", 2, "第一条の本文。"),
            hit("h2", 6, "第六条の本文。"),
            hit("h3", 3, "第三条の本文。"),
          ],
          excerpt: false,
          matchIds: ["h1", "h2", "h3"],
        };
      }
      if (path.endsWith("同ページ.pdf")) {
        const hit = (id: string, page: number, body: string) => ({
          id,
          title: "文書",
          snippet: body,
          path,
          score: 1,
          source: "local",
          previewText: body,
          page,
          unitLabel: `${page}ページ`,
        });
        return {
          units: [
            hit("s1", 2, "甲の本文。"),
            hit("s2", 2, "乙の本文。"),
            hit("s3", 4, "丙の本文。"),
          ],
          excerpt: false,
          matchIds: ["s1", "s2", "s3"],
        };
      }
      if (path.endsWith("遅い.pdf")) {
        const hit = (id: string, page: number, body: string) => ({
          id,
          title: "文書",
          snippet: body,
          path,
          score: 1,
          source: "local",
          previewText: body,
          page,
          unitLabel: `${page}ページ`,
        });
        return {
          units: [
            hit("a", 1, "第一条の本文。"),
            hit("b", 2, "第二条の本文。"),
            hit("p3", 3, "第三条の本文。"),
          ],
          excerpt: false,
          matchIds: ["a", "b", "p3"],
        };
      }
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
    if (cmd === "ocr_page_marks") return [];
    if (cmd === "pdf_preview_close") return null;
    if (cmd === "pdf_preview_info") {
      const count = path.endsWith("複数.pdf")
        ? 6
        : path.endsWith("同ページ.pdf") || path.endsWith("遅い.pdf")
          ? 4
          : 1;
      const info = {
        pageCount: count,
        pages: Array.from({ length: count }, () => ({ width: 200, height: 280 })),
      };
      if (path.endsWith("遅い.pdf")) {
        return new Promise<typeof info>((resolve, reject) => {
          armPdfInfo(info, resolve, reject);
        });
      }
      return info;
    }
    if (cmd === "pdf_preview_page") {
      if (path.endsWith("遅い.pdf")) {
        return new Promise<PageImage>((resolve) => {
          armPdfPage(resolve);
        });
      }
      return { mime: "image/jpeg", dataUrl: "data:image/jpeg;base64,AA==" };
    }
    return null;
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(),
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    setTitle: async () => {},
  }),
}));

beforeEach(() => {
  pdfInfoWaiters.length = 0;
  pdfPageWaiters.length = 0;
  Element.prototype.scrollIntoView = () => {};
});

afterEach(() => {
  Element.prototype.scrollIntoView = originalScrollIntoView;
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
    expect(
      screen.getByText(/ホストを更新するとファイル全体のプレビューが使えます/),
    ).toBeTruthy();
    expect(
      screen.queryByText("長いファイルのため、マッチ周辺の抜粋です"),
    ).toBeNull();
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

  it("shows page images by default for a text PDF and still for a scan", async () => {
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
    expect(await screen.findByRole("button", { name: "文字で表示" })).toBeTruthy();
    expect(await screen.findByText("1 / 1")).toBeTruthy();
    expect(document.querySelector(".preview-unit")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "文字で表示" }));
    expect(document.querySelector(".preview-unit .preview-body")?.textContent).toContain(
      "損害賠償",
    );
    expect(screen.queryByText("1 / 1")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "ページ画像で表示" }));
    expect(await screen.findByText("1 / 1")).toBeTruthy();
    expect(screen.getByRole("button", { name: "文字で表示" })).toBeTruthy();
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
    const { unmount } = render(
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
    unmount();
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/契約.pdf",
          title: "契約",
          query: "",
        }}
      />,
    );
    await waitFor(() => {
      expect(document.querySelector(".preview-unit .preview-body")?.textContent).toContain(
        "損害賠償",
      );
    });
    expect(document.querySelector(".pdf-pages")).toBeNull();
    expect(screen.queryByRole("button", { name: "ページ画像で表示" })).toBeNull();
    expect(screen.queryByRole("button", { name: "文字で表示" })).toBeNull();
  });

  it("scrolls a Windows text PDF to the opened hit and follows ← →", async () => {
    setUserAgent("Windows");
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function () {
      scrolled.push(this);
    };
    const lastPage = () => {
      for (let i = scrolled.length - 1; i >= 0; i--) {
        const page = (scrolled[i] as HTMLElement).dataset.pdfPage;
        if (page != null) return page;
      }
      return undefined;
    };
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/複数.pdf",
          title: "複数",
          paragraphId: "h2",
          query: "条",
        }}
      />,
    );
    expect(await screen.findByText("マッチ 2 / 3 · p.6")).toBeTruthy();
    expect(await screen.findByText("6 / 6")).toBeTruthy();
    await waitFor(() => {
      expect(lastPage()).toBe("5");
    });
    expect(screen.queryByText("第六条の本文。")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "次のマッチ" }));
    expect(await screen.findByText("マッチ 3 / 3 · p.3")).toBeTruthy();
    await waitFor(() => {
      expect(lastPage()).toBe("2");
    });
    expect(document.querySelector(".pdf-pages")).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "前のマッチ" }));
    expect(await screen.findByText("マッチ 2 / 3 · p.6")).toBeTruthy();
    await waitFor(() => {
      expect(lastPage()).toBe("5");
    });

    fireEvent.click(screen.getByRole("button", { name: "前のマッチ" }));
    expect(await screen.findByText("マッチ 1 / 3 · p.2")).toBeTruthy();
    await waitFor(() => {
      expect(lastPage()).toBe("1");
    });
  });

  it("scrolls again when the next match stays on the same page", async () => {
    setUserAgent("Windows");
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function () {
      scrolled.push(this);
    };
    const pageCalls = (pdfPage: string) =>
      scrolled.filter((el) => (el as HTMLElement).dataset.pdfPage === pdfPage).length;
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/同ページ.pdf",
          title: "同ページ",
          paragraphId: "s1",
          query: "本文",
        }}
      />,
    );
    expect(await screen.findByText("マッチ 1 / 3 · p.2")).toBeTruthy();
    expect(await screen.findByText("2 / 4")).toBeTruthy();
    await waitFor(() => {
      expect(pageCalls("1")).toBeGreaterThan(0);
    });
    const before = pageCalls("1");
    const scroller = document.querySelector(".preview-scroll");
    if (scroller) scroller.scrollTop = 800;
    fireEvent.click(screen.getByRole("button", { name: "次のマッチ" }));
    expect(await screen.findByText("マッチ 2 / 3 · p.2")).toBeTruthy();
    await waitFor(() => {
      expect(pageCalls("1")).toBeGreaterThan(before);
    });
  });

  it("shows indexed text while page images load, then the hit page", async () => {
    setUserAgent("Windows");
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function () {
      scrolled.push(this);
    };
    const lastPdfPage = () => {
      for (let i = scrolled.length - 1; i >= 0; i--) {
        const page = (scrolled[i] as HTMLElement).dataset.pdfPage;
        if (page != null) return page;
      }
      return undefined;
    };
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.pdf",
          title: "遅い",
          paragraphId: "p3",
          query: "第三条",
        }}
      />,
    );
    expect(
      await screen.findByText((_, node) => {
        return (
          node?.classList.contains("preview-body") === true &&
          (node.textContent ?? "").includes("第三条の本文。")
        );
      }),
    ).toBeTruthy();
    expect(screen.queryByText("読み込み中…")).toBeNull();
    expect(document.querySelector(".pdf-pages")).toBeNull();
    expect(screen.getByRole("button", { name: "ページ画像で表示" })).toBeTruthy();

    await releaseArmedPdfInfo();
    expect(document.querySelector(".pdf-pages")).toBeNull();
    expect(document.querySelector('[data-preview-unit="p3"]')).toBeTruthy();

    await finishPdfPageLoad("3 / 4");
    await waitFor(() => {
      expect(lastPdfPage()).toBe("2");
    });
    expect(document.querySelector('[data-preview-unit="p3"]')).toBeNull();
  });

  it("keeps the text node when 文字で表示 is chosen and the page image arrives", async () => {
    setUserAgent("Windows");
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.pdf",
          title: "遅い",
          paragraphId: "p3",
          query: "第三条",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "ページ画像で表示" }));
    fireEvent.click(await screen.findByRole("button", { name: "文字で表示" }));
    const textNode = document.querySelector('[data-preview-unit="p3"]');
    expect(textNode).toBeTruthy();

    await waitFor(() => {
      expect(pdfInfoWaiters.length).toBeGreaterThan(0);
    });
    await act(async () => {
      while (pdfInfoWaiters.length > 0) {
        const next = pdfInfoWaiters.shift();
        next?.resolve(next.info);
      }
      while (pdfPageWaiters.length > 0) {
        pdfPageWaiters.shift()?.(PAGE_IMAGE);
      }
    });
    expect(document.querySelector('[data-preview-unit="p3"]')).toBe(textNode);
    expect(document.querySelector(".pdf-pages")).toBeNull();
    expect(screen.queryByText("3 / 4")).toBeNull();
    expect(screen.getByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
  });

  it("does not show a PDF error after 文字で表示", async () => {
    setUserAgent("Windows");
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.pdf",
          title: "遅い",
          paragraphId: "p3",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "ページ画像で表示" }));
    fireEvent.click(await screen.findByRole("button", { name: "文字で表示" }));
    await rejectArmedPdfInfo();
    expect(screen.queryByText("PDF を読めません")).toBeNull();
    expect(screen.getByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
    expect(document.querySelector('[data-preview-unit="p3"] .preview-body')?.textContent).toContain(
      "第三条",
    );
  });

  it("shows text again for a later hit in the same PDF", async () => {
    setUserAgent("Windows");
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function () {
      scrolled.push(this);
    };
    const { rerender } = render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.pdf",
          title: "遅い",
          paragraphId: "p3",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
    await releaseArmedPdfInfo();
    await finishPdfPageLoad("3 / 4");

    rerender(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.pdf",
          title: "遅い",
          paragraphId: "a",
          query: "",
        }}
      />,
    );
    expect(await screen.findByText("第一条の本文。")).toBeTruthy();
    expect(document.querySelector(".pdf-pages")).toBeNull();
    await releaseArmedPdfInfo();
    expect(document.querySelector(".pdf-pages")).toBeNull();
    await finishPdfPageLoad("1 / 4");
    await waitFor(() => {
      const last = [...scrolled].reverse().find((el) => (el as HTMLElement).dataset.pdfPage != null);
      expect((last as HTMLElement | undefined)?.dataset.pdfPage).toBe("0");
    });
  });

  it("ignores a pending PDF when the preview switches files", async () => {
    setUserAgent("Windows");
    const { rerender } = render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/遅い.pdf",
          title: "遅い",
          paragraphId: "p3",
          query: "",
        }}
      />,
    );
    expect(await screen.findByText("第三条の本文。")).toBeTruthy();
    await waitFor(() => {
      expect(pdfInfoWaiters.length).toBeGreaterThan(0);
    });
    const slow = pdfInfoWaiters.shift();
    expect(slow).toBeTruthy();
    rerender(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/契約.pdf",
          title: "契約",
          query: "",
        }}
      />,
    );
    expect(await screen.findByText("1 / 1")).toBeTruthy();
    await act(async () => {
      slow?.resolve(slow.info);
    });
    expect(screen.getByText("1 / 1")).toBeTruthy();
    expect(screen.queryByText("第三条の本文。")).toBeNull();
    expect(document.querySelector('[data-preview-unit="p3"]')).toBeNull();
  });

  it("shows interim text when the same hit is opened again", async () => {
    setUserAgent("Windows");
    const hit = {
      origin: "search" as const,
      path: "C:/docs/遅い.pdf",
      title: "遅い",
      paragraphId: "p3",
      query: "",
    };
    const { rerender } = render(<PreviewView target={hit} />);
    expect(await screen.findByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
    await releaseArmedPdfInfo();
    await finishPdfPageLoad("3 / 4");

    rerender(<PreviewView target={{ ...hit }} />);
    expect(await screen.findByText("第三条の本文。")).toBeTruthy();
    expect(screen.queryByText("読み込み中…")).toBeNull();
    expect(document.querySelector(".pdf-pages")).toBeNull();
    expect(screen.getByRole("button", { name: "ページ画像で表示" })).toBeTruthy();
  });
});
