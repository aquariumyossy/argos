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
  mockInvoke.mockImplementation(async (cmd: string, args?: { title?: string; memo?: string }) => {
    switch (cmd) {
      case "list_notes":
        return [note];
      case "get_active_note":
        return note;
      case "list_note_items":
        return [];
      case "list_note_versions":
        return { versions: [], aiUpdatedAt: null };
      case "create_note":
        return { ...note, id: "n2", title: args?.title ?? "無題のノート", memo: "" };
      case "update_note_memo":
        return { ...note, memo: args?.memo ?? note.memo };
      case "rename_note":
        return { ...note, title: args?.title ?? note.title };
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

describe("notes window keys", () => {
  it("creates a note with Ctrl+N and focuses search with Ctrl+F", async () => {
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    fireEvent.keyDown(window, { key: "n", ctrlKey: true });
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("create_note", { title: "無題のノート" });
    });
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(document.activeElement).toBe(screen.getByRole("searchbox", { name: "ノートを検索" }));
  });

  it("starts rename with F2 and shows unsaved while the memo is dirty", async () => {
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    fireEvent.keyDown(window, { key: "F2" });
    expect(screen.getByRole("textbox", { name: "ノートの名前" })).toBeTruthy();
    fireEvent.keyDown(screen.getByRole("textbox", { name: "ノートの名前" }), { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    const box = await screen.findByPlaceholderText("このノートについてのメモ（Markdown）");
    fireEvent.change(box, { target: { value: "下書き" } });
    const unsaved = screen.getByRole("status");
    expect(unsaved.textContent).toBe("未保存");
    expect(unsaved.closest(".notes-main-head")).toBeTruthy();
    expect(unsaved.closest(".notes-pane-head")).toBeNull();
    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("update_note_memo", { id: "n1", memo: "下書き" });
    });
  });

  it("ignores Ctrl+N while the IME is composing and does not treat Ctrl+Alt+N as new", async () => {
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    fireEvent.keyDown(window, { key: "n", ctrlKey: true, isComposing: true, keyCode: 229 });
    fireEvent.keyDown(window, { key: "n", ctrlKey: true, altKey: true });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "create_note")).toBe(false);
  });

  it("prevents the native shortcut on a repeated keydown without running the action twice", async () => {
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    expect(fireEvent.keyDown(window, { key: "n", ctrlKey: true })).toBe(false);
    await waitFor(() => {
      expect(mockInvoke.mock.calls.filter((call) => call[0] === "create_note")).toHaveLength(1);
    });
    expect(fireEvent.keyDown(window, { key: "n", ctrlKey: true, repeat: true })).toBe(false);
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "create_note")).toHaveLength(1);
  });

  it("ignores Ctrl+N and F2 while typing in the memo", async () => {
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    const box = await screen.findByPlaceholderText("このノートについてのメモ（Markdown）");
    fireEvent.keyDown(box, { key: "n", ctrlKey: true });
    fireEvent.keyDown(box, { key: "F2" });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "create_note")).toBe(false);
    expect(screen.queryByRole("textbox", { name: "ノートの名前" })).toBeNull();
  });

  it("keeps a failed memo unsaved mark on that note only", async () => {
    const other = { ...note, id: "n2", title: "別件", memo: "別メモ" };
    let active = note;
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string }) => {
      switch (cmd) {
        case "list_notes":
          return [note, other];
        case "get_active_note":
          return active;
        case "set_active_note":
          active = args?.id === "n2" ? other : note;
          return active;
        case "list_note_items":
          return [];
        case "list_note_versions":
          return { versions: [], aiUpdatedAt: null };
        case "update_note_memo":
          throw new Error("保存できません");
        default:
          return null;
      }
    });
    render(<Notes />);
    await screen.findByRole("button", { name: "新規" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    const box = await screen.findByPlaceholderText("このノートについてのメモ（Markdown）");
    fireEvent.change(box, { target: { value: "失敗する下書き" } });
    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    expect(await screen.findByRole("status")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "別件" }));
    await waitFor(() => {
      expect(screen.queryByText("未保存")).toBeNull();
    });
  });
});
