import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";

const { mockInvoke } = vi.hoisted(() => ({ mockInvoke: vi.fn() }));

function remoteUnit(id: string, path: string, text: string) {
  return {
    id,
    title: "共有文書",
    snippet: text,
    path,
    score: 1,
    source: "remote",
    previewText: text,
    highlightTerms: ["契約"],
  };
}

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
  emit: vi.fn(),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setTitle: vi.fn().mockResolvedValue(undefined) }),
}));

afterEach(() => {
  cleanup();
});

beforeEach(() => {
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(
    async (cmd: string, args?: { source?: string; path?: string }) => {
      if (cmd === "get_settings") return { fontSize: 14 };
      if (cmd === "ocr_page_marks") return [];
      if (cmd === "preview_file" && args?.source === "remote") {
        return {
          units: [
            remoteUnit("u1", args.path ?? "", "第一条 契約の定義"),
            remoteUnit("u2", args.path ?? "", "第二条 契約期間"),
          ],
          excerpt: false,
          matchIds: ["u1", "u2"],
        };
      }
      if (cmd === "preview_file") {
        return { units: [], excerpt: false, matchIds: [] };
      }
      return {};
    },
  );
});

describe("PreviewView remote full preview", () => {
  it("shows the remote badge and indexed paragraphs when the host supports preview_file", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/Share/契約.txt",
          title: "契約",
          source: "remote",
          query: "契約",
          fallbackBody: "検索抜粋のみ",
          paragraphId: "u1",
        }}
      />,
    );
    await waitFor(() => {
      expect(document.querySelector("[data-preview-unit='u1']")).toBeTruthy();
    });
    expect(document.querySelector("[data-preview-unit='u2']")).toBeTruthy();
    expect(document.querySelector(".preview-remote-badge")?.textContent).toBe(
      "リモート",
    );
    expect(screen.queryByText("リモートのため抜粋のみ")).toBeNull();
    expect(screen.queryByText("検索抜粋のみ")).toBeNull();
  });

  it("shows the search excerpt while waiting for the remote host", async () => {
    let resolvePreview: ((value: unknown) => void) | undefined;
    const pending = new Promise((resolve) => {
      resolvePreview = resolve;
    });
    mockInvoke.mockImplementation(
      async (cmd: string, args?: { source?: string; path?: string }) => {
        if (cmd === "get_settings") return { fontSize: 14 };
        if (cmd === "ocr_page_marks") return [];
        if (cmd === "preview_file" && args?.source === "remote") {
          return pending;
        }
        return {};
      },
    );
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/Share/wait.txt",
          source: "remote",
          query: "契約",
          fallbackBody: "待機中の抜粋",
        }}
      />,
    );
    expect(await screen.findByText("待機中の抜粋")).toBeTruthy();
    expect(screen.queryByText("読み込み中…")).toBeNull();
    resolvePreview?.({
      units: [remoteUnit("u9", "C:/Share/wait.txt", "ホストから届いた本文")],
      excerpt: false,
      matchIds: ["u9"],
    });
    await waitFor(() => {
      expect(screen.getByText("ホストから届いた本文")).toBeTruthy();
    });
    expect(document.querySelector(".preview-remote-badge")).toBeTruthy();
  });

  it("falls back when the remote host returns empty units", async () => {
    mockInvoke.mockImplementation(
      async (cmd: string, args?: { source?: string }) => {
        if (cmd === "get_settings") return { fontSize: 14 };
        if (cmd === "ocr_page_marks") return [];
        if (cmd === "preview_file" && args?.source === "remote") {
          return { units: [], excerpt: false, matchIds: [] };
        }
        return {};
      },
    );
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/Share/empty.txt",
          source: "remote",
          query: "q",
          fallbackBody: "検索だけの抜粋",
        }}
      />,
    );
    await waitFor(() => {
      expect(screen.getByText("検索だけの抜粋")).toBeTruthy();
      expect(
        screen.getByText(/リモートプレビューを取得できませんでした/),
      ).toBeTruthy();
      expect(document.querySelector(".preview-remote-badge")).toBeNull();
    });
    expect(
      screen.queryByText("長いファイルのため、マッチ周辺の抜粋です"),
    ).toBeNull();
  });

  it("falls back on network errors with a short notice", async () => {
    mockInvoke.mockImplementation(
      async (cmd: string, args?: { source?: string }) => {
        if (cmd === "get_settings") return { fontSize: 14 };
        if (cmd === "ocr_page_marks") return [];
        if (cmd === "preview_file" && args?.source === "remote") {
          throw new Error("REMOTE_PREVIEW_FAILED:timeout");
        }
        return {};
      },
    );
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/Share/memo.txt",
          source: "remote",
          query: "q",
          fallbackBody: "抜粋本文",
        }}
      />,
    );
    await waitFor(() => {
      expect(screen.getByText("抜粋本文")).toBeTruthy();
    });
    expect(
      screen.getByText(/リモートプレビューの読み込みに失敗しました/),
    ).toBeTruthy();
  });
});