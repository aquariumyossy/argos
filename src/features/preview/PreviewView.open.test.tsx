import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";

const { mockInvoke } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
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
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: { path?: string }) => {
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      const path = args?.path || "";
      return {
        units: [
          {
            id: "p1",
            title: "資料",
            snippet: "本文",
            path,
            score: 1,
            source: path.startsWith("outlook:") ? "outlook" : "",
            previewText: "本文",
            docKind: path.startsWith("statute:") ? "statute" : "",
          },
        ],
        excerpt: false,
        matchIds: ["p1"],
      };
    }
    if (cmd === "ocr_page_marks") {
      const path = args?.path || "";
      if (path.endsWith("skip.pdf")) {
        return [
          {
            page: 1,
            aiCorrected: false,
            skipReason: "ページが大きすぎるため読み取りを省略しました",
            status: "skipped",
          },
          {
            page: 2,
            aiCorrected: false,
            skipReason: "文字が少なく読み取り対象外です",
            status: "skipped",
          },
        ];
      }
      return [];
    }
    return null;
  });
});

afterEach(() => {
  cleanup();
});

describe("preview open actions", () => {
  it("keeps a single Word open action and truncates the path", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/とても長いフォルダ名/契約書.docx",
          title: "契約書",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "Wordで開く" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "ファイルを開く" })).toBeNull();
    const path = document.querySelector(".preview-path");
    expect(path?.getAttribute("title")).toBe("C:/docs/とても長いフォルダ名/契約書.docx");
  });

  it("hides the folder button for mail, Chatwork, and law previews", async () => {
    const { rerender } = render(
      <PreviewView
        target={{
          origin: "search",
          path: "outlook:store/entry",
          title: "受信メール",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "Outlookで開く" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "フォルダを開く" })).toBeNull();

    rerender(
      <PreviewView
        target={{
          origin: "search",
          path: "chatwork:10/20",
          title: "進捗",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "Chatworkで開く" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "フォルダを開く" })).toBeNull();

    rerender(
      <PreviewView
        target={{
          origin: "search",
          path: "statute:129AC0000000089:1",
          title: "民法",
          query: "",
        }}
      />,
    );
    expect(await screen.findByText("本文")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "フォルダを開く" })).toBeNull();
  });

  it("uses the same hideFolder check for the folder button and Shift+Enter", async () => {
    const { rerender } = render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/契約書.txt",
          title: "契約書",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "フォルダを開く" })).toBeTruthy();
    fireEvent.keyDown(window, { key: "Enter", shiftKey: true });
    await waitFor(() => {
      expect(mockInvoke.mock.calls.map((call) => call[0])).toContain("open_containing_folder");
    });

    mockInvoke.mockClear();
    rerender(
      <PreviewView
        target={{
          origin: "search",
          path: "outlook:store/entry",
          title: "受信メール",
          query: "",
        }}
      />,
    );
    expect(await screen.findByRole("button", { name: "Outlookで開く" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "フォルダを開く" })).toBeNull();
    fireEvent.keyDown(window, { key: "Enter", shiftKey: true });
    expect(mockInvoke.mock.calls.map((call) => call[0])).not.toContain("open_containing_folder");
  });

  it("keeps multi-page OCR skip reasons readable instead of truncating them as a path", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/skip.pdf",
          title: "skip",
          query: "",
        }}
      />,
    );
    const reason = await screen.findByText(
      "1ページ: ページが大きすぎるため読み取りを省略しました 2ページ: 文字が少なく読み取り対象外です",
    );
    expect(reason.className).toContain("preview-ocr-skip");
    expect(reason.className).not.toContain("preview-path");
    expect(reason.getAttribute("title")).toContain("2ページ: 文字が少なく読み取り対象外です");
  });
});
