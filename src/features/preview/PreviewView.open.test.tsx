import { cleanup, render, screen } from "@testing-library/react";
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
    if (cmd === "ocr_page_marks") return [];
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
});
