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
    expect(screen.getByRole("status").textContent).toBe("未保存");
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
});
