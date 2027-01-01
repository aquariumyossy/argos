import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Notes from "./Notes";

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

vi.mock("mermaid", () => ({
  default: {
    initialize: () => {},
    render: async () => ({ svg: "<svg></svg>" }),
  },
}));

const note = {
  id: "n1",
  title: "事件",
  memo: "メモ",
  viewMode: "list",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

beforeEach(() => {
  localStorage.clear();
  mockInvoke.mockReset();
});

afterEach(() => {
  cleanup();
});

function mockNotes(list: typeof note[]) {
  mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; title?: string }) => {
    switch (cmd) {
      case "list_notes":
        return list;
      case "get_active_note":
        return list[0] ?? null;
      case "list_note_items":
        return [];
      case "list_note_versions":
        return { versions: [], aiUpdatedAt: null };
      case "rename_note":
        return { ...note, title: args?.title ?? note.title };
      default:
        return null;
    }
  });
}

describe("notes findability", () => {
  it("keeps 新規 and opens 追加 with template and file actions", async () => {
    mockNotes([note]);
    render(<Notes />);
    expect(await screen.findByRole("button", { name: "新規" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "取込" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "追加" }));
    const menu = screen.getByRole("menu");
    expect(menu.style.position).toBe("fixed");
    expect(screen.getByRole("menuitem", { name: "ひな形から作る" })).toBeTruthy();
    expect(screen.getByRole("menuitem", { name: "ファイルを取り込む" })).toBeTruthy();
  });

  it("puts a template entry on the empty notes screen", async () => {
    mockNotes([]);
    render(<Notes />);
    expect(await screen.findByText("ノートがありません。新規作成するか、検索結果からキープしてください。")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "ひな形から作る" }));
    expect(screen.getByRole("dialog", { name: "ひな形から作る" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "同梱ひな形から追加" }).getAttribute("aria-selected")).toBe(
      "true",
    );
  });

  it("renames the open note from a double-click on the header title", async () => {
    mockNotes([note]);
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    const title = document.querySelector(".notes-main-title");
    if (!(title instanceof HTMLButtonElement)) throw new Error("ノート見出しがありません");
    expect(title.getAttribute("title")).toBe("ダブルクリックで名前変更");
    fireEvent.doubleClick(title);
    const input = screen.getByRole("textbox", { name: "ノートの名前" });
    fireEvent.change(input, { target: { value: "準備書面" } });
    fireEvent.blur(input);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("rename_note", { id: "n1", title: "準備書面" });
    });
  });

  it("does not end a header rename while Japanese IME is composing", async () => {
    mockNotes([note]);
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    const title = document.querySelector(".notes-main-title");
    if (!(title instanceof HTMLButtonElement)) throw new Error("ノート見出しがありません");
    fireEvent.doubleClick(title);
    const input = screen.getByRole("textbox", { name: "ノートの名前" });
    fireEvent.change(input, { target: { value: "準備" } });
    fireEvent.keyDown(input, { key: "Enter", isComposing: true, keyCode: 229 });
    fireEvent.keyDown(input, { key: "Escape", isComposing: true, keyCode: 229 });
    expect(screen.getByRole("textbox", { name: "ノートの名前" })).toBeTruthy();
    expect(mockInvoke.mock.calls.some((call) => call[0] === "rename_note")).toBe(false);
  });

  it("does not save a header rename on the IME Enter keyCode 229", async () => {
    mockNotes([note]);
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    const title = document.querySelector(".notes-main-title");
    if (!(title instanceof HTMLButtonElement)) throw new Error("ノート見出しがありません");
    fireEvent.doubleClick(title);
    const input = screen.getByRole("textbox", { name: "ノートの名前" });
    fireEvent.change(input, { target: { value: "準備書面" } });
    fireEvent.keyDown(input, { key: "Enter", isComposing: false, keyCode: 229 });
    expect(screen.getByRole("textbox", { name: "ノートの名前" })).toBeTruthy();
    expect(mockInvoke.mock.calls.some((call) => call[0] === "rename_note")).toBe(false);
  });

  it("drops a header rename when the open note changes", async () => {
    const other = { ...note, id: "n2", title: "別件", sortOrder: 1 };
    let current = note;
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; title?: string }) => {
      switch (cmd) {
        case "list_notes":
          return [note, other];
        case "get_active_note":
          return current;
        case "set_active_note":
          current = args?.id === other.id ? other : note;
          return current;
        case "list_note_items":
          return [];
        case "list_note_versions":
          return { versions: [], aiUpdatedAt: null };
        default:
          return null;
      }
    });
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    const title = document.querySelector(".notes-main-title");
    if (!(title instanceof HTMLButtonElement)) throw new Error("ノート見出しがありません");
    fireEvent.doubleClick(title);
    fireEvent.change(screen.getByRole("textbox", { name: "ノートの名前" }), {
      target: { value: "書き換え" },
    });
    fireEvent.click(screen.getByRole("button", { name: "別件" }));
    await waitFor(() => {
      expect(document.querySelector(".notes-main-title")?.textContent).toBe("別件");
    });
    expect(screen.queryByRole("textbox", { name: "ノートの名前" })).toBeNull();
    expect(
      mockInvoke.mock.calls.some(
        (call) => call[0] === "rename_note" && (call[1] as { id?: string } | undefined)?.id === "n2",
      ),
    ).toBe(false);
  });
});
