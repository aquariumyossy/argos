import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Notes from "./Notes";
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
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: vi.fn(),
}));

const note = {
  id: "n1",
  title: "事件",
  memo: "メモ",
  viewMode: "grid",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

const paragraph = {
  id: "i1",
  noteId: "n1",
  sortOrder: 0,
  query: "解除",
  paragraphId: "C:\\docs\\a.txt#1",
  itemJson: JSON.stringify({
    path: "C:\\docs\\a.txt",
    title: "契約書",
    source: "index",
    paragraphId: "C:\\docs\\a.txt#1",
    body: "この本文は出さない",
    label: "第3条",
    page: 2,
    badge: false,
  }),
  memo: "",
  createdAt: 1,
};

const web = {
  id: "i2",
  noteId: "n1",
  sortOrder: 1,
  query: "",
  paragraphId: "https://example.com/law",
  itemJson: JSON.stringify({
    path: "https://example.com/law",
    title: "解説",
    source: "web",
    paragraphId: "https://example.com/law",
    body: "",
    badge: true,
  }),
  memo: "",
  createdAt: 2,
};

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("argos.notes.printOpts", JSON.stringify({ noteMemo: false }));
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "list_notes":
        return [note];
      case "get_active_note":
        return note;
      case "list_note_items":
        return [paragraph, web];
      case "list_note_versions":
        return { versions: [], aiUpdatedAt: null };
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

describe("note keeps", () => {
  it("shows every keep as a badge in a left-right layout", async () => {
    render(<Notes />);
    const file = await screen.findByRole("button", { name: "契約書" });
    expect(
      document.querySelector(".notes-memo-pane .notes-pane-head-title")?.textContent,
    ).toBe("ノート");
    expect(screen.getByRole("tab", { name: "出典 2 件" }).getAttribute("aria-selected")).toBe(
      "true",
    );
    expect(screen.getByRole("tab", { name: "目次" })).toBeTruthy();
    const page = screen.getByRole("button", { name: "解説" });
    const keepPane = document.querySelector(".notes-keep-pane");
    if (!keepPane) throw new Error("出典ペインがありません");
    const removes = within(keepPane as HTMLElement).getAllByRole("button", { name: "削除" });
    expect(removes).toHaveLength(2);
    fireEvent.click(removes[1]);
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("remove_note_item", { id: "i2" });
    });
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "open_web_url",
      expect.anything(),
    );
    expect(screen.queryByText("この本文は出さない")).toBeNull();
    expect(screen.getByText("第3条")).toBeTruthy();
    expect(screen.queryByText("第3条 · p.2")).toBeNull();
    expect(file.getAttribute("title")).toBe("この本文は出さない");
    expect(screen.queryByRole("button", { name: "上下" })).toBeNull();
    expect(screen.queryByRole("button", { name: "左右" })).toBeNull();
    expect(screen.queryByRole("button", { name: "リスト" })).toBeNull();
    expect(screen.queryByRole("button", { name: "グリッド" })).toBeNull();
    expect(screen.queryByRole("button", { name: "整形" })).toBeNull();
    const print = vi.spyOn(window, "print").mockImplementation(() => {});
    fireEvent.click(screen.getByRole("button", { name: "印刷" }));
    expect(document.querySelector(".notes")?.classList.contains("print-omit-note-memo")).toBe(
      false,
    );
    expect(screen.queryByRole("checkbox", { name: "パス" })).toBeNull();
    expect(screen.queryByRole("checkbox", { name: "検索クエリ" })).toBeNull();
    expect(screen.queryByRole("checkbox", { name: "アイテムメモ" })).toBeNull();
    expect(screen.queryByRole("checkbox", { name: "ノートメモ" })).toBeNull();
    expect(screen.queryByRole("menu")).toBeNull();
    await vi.waitFor(() => {
      expect(print).toHaveBeenCalled();
    });
    print.mockRestore();
    expect(document.querySelector(".notes-split--row")).not.toBeNull();
    expect(document.querySelector(".notes-split--col")).toBeNull();

    fireEvent.click(page);
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("open_web_url", {
        url: "https://example.com/law",
      });
    });

    fireEvent.click(file);
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "show_preview_window",
        expect.objectContaining({
          target: expect.objectContaining({
            path: "C:\\docs\\a.txt",
            paragraphId: "C:\\docs\\a.txt#1",
          }),
        }),
      );
    });

    fireEvent.click(screen.getByRole("tab", { name: "目次" }));
    expect(screen.getByText("見出しがありません")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    fireEvent.change(screen.getByPlaceholderText("このノートについてのメモ（Markdown）"), {
      target: { value: "本文\n## 争点\n詳細" },
    });
    expect(screen.getByRole("button", { name: "争点" })).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: "出典 2 件" }));
    expect(screen.getByRole("button", { name: "契約書" })).toBeTruthy();
  });
});

describe("note deletion", () => {
  async function askToDelete() {
    render(<Notes />);
    await screen.findByRole("button", { name: "契約書" });
    const trash = document.querySelector<HTMLButtonElement>(
      '.notes-list-title ~ button[aria-label="削除"]',
    );
    if (!trash) throw new Error("ノートの削除ボタンがありません");
    fireEvent.click(trash);
    return screen.getByRole("alertdialog", { name: "ノートを削除" });
  }

  function deleted() {
    return mockInvoke.mock.calls.filter((call) => call[0] === "delete_note");
  }

  it("names the note and what goes with it", async () => {
    const dialog = await askToDelete();
    expect(dialog.textContent).toContain("事件");
    expect(dialog.textContent).toContain("版の履歴");
    expect(dialog.textContent).toContain("原本ファイルは変わりません。");
    expect(deleted()).toHaveLength(0);
  });

  it.each(["キャンセル", "Escape"] as const)("keeps the note on %s", async (answer) => {
    await askToDelete();
    await answerConfirm(answer);
    expect(deleted()).toHaveLength(0);
  });

  it("deletes the note on 削除", async () => {
    await askToDelete();
    await answerConfirm("削除");
    await vi.waitFor(() => expect(mockInvoke).toHaveBeenCalledWith("delete_note", { id: "n1" }));
  });
});
