import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";
import { answerConfirm } from "../../components/confirmDialogTestHelpers";

const { mockInvoke } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async () => () => {},
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onFocusChanged: async () => () => {},
    onCloseRequested: async () => () => {},
  }),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: async () => () => {},
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
}));

const thread = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

const source = {
  id: "s1",
  threadId: thread.id,
  path: "C:\\docs\\契約書.txt",
  title: "契約書",
  paragraphId: "p1",
  grain: "unit",
  body: "本文",
  sortOrder: 0,
  createdAt: 1,
};

beforeEach(() => {
  localStorage.clear();
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "is_app_ready":
        return true;
      case "get_settings":
        return { fontSize: 14, llmMaxContextTokens: 131_072, searchMode: "local" };
      case "llm_thinking_budget":
        return { state: "unset" };
      case "llm_list_threads":
        return [thread];
      case "llm_get_active_thread":
        return thread;
      case "llm_list_sources":
        return [source];
      case "llm_file_grain_meter":
        return { tokens: 200_000, bodyTrimmed: true };
      case "llm_set_source_grain":
        return { sources: [source], removed: 0 };
      case "llm_list_messages":
      case "list_notes":
      case "list_folders":
        return [];
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

function invoked(command: string) {
  return mockInvoke.mock.calls.filter((call) => call[0] === command);
}

describe("chat thread deletion", () => {
  async function askToDelete() {
    render(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: "会話を削除" }));
    return screen.getByRole("alertdialog", { name: "会話を削除" });
  }

  it("names the thread and what goes with it", async () => {
    const dialog = await askToDelete();
    expect(dialog.textContent).toContain("契約の相談");
    expect(dialog.textContent).toContain("添付ファイルの作業コピー");
    expect(dialog.textContent).toContain("原本ファイルは変わりません。");
    expect(invoked("llm_delete_thread")).toHaveLength(0);
  });

  it.each(["キャンセル", "Escape"] as const)("keeps the thread on %s", async (answer) => {
    await askToDelete();
    await answerConfirm(answer);
    expect(invoked("llm_delete_thread")).toHaveLength(0);
  });

  it("deletes the thread on 削除", async () => {
    await askToDelete();
    await answerConfirm("削除");
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("llm_delete_thread", { id: "thread-a" }),
    );
  });
});

describe("reading a whole file that will not fit", () => {
  async function askToLoad() {
    render(<Chat />);
    fireEvent.click(await screen.findByTitle("クリックでファイル全体を読ませる"));
    return screen.findByRole("alertdialog", { name: "全文を読み込む" });
  }

  it.each(["キャンセル", "Escape"] as const)("keeps the paragraph on %s", async (answer) => {
    await askToLoad();
    await answerConfirm(answer);
    expect(invoked("llm_set_source_grain")).toHaveLength(0);
  });

  it("loads the file on 読み込む", async () => {
    await askToLoad();
    await answerConfirm("読み込む");
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("llm_set_source_grain", {
        id: "s1",
        grain: "file",
      }),
    );
  });
});
