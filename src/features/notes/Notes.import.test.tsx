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

const existing = {
  id: "n1",
  title: "【手順】時系列表の作り方",
  memo: "既存",
  viewMode: "list",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

let created: { id: string; title: string; memo: string }[] = [];

beforeEach(() => {
  localStorage.clear();
  created = [];
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: { title?: string; id?: string; memo?: string }) => {
    switch (cmd) {
      case "list_notes":
        return [existing, ...created.map((row, i) => ({
          id: row.id,
          title: row.title,
          memo: row.memo,
          viewMode: "list",
          sortOrder: i + 1,
          createdAt: 3,
          updatedAt: 4,
        }))];
      case "get_active_note":
        return existing;
      case "list_note_items":
        return [];
      case "list_note_versions":
        return { versions: [], aiUpdatedAt: null };
      case "create_note": {
        const row = {
          id: `new-${created.length + 1}`,
          title: args?.title ?? "",
          memo: "",
        };
        created.push(row);
        return { ...row, viewMode: "list", sortOrder: created.length, createdAt: 3, updatedAt: 4 };
      }
      case "update_note_memo": {
        const row = created.find((item) => item.id === args?.id);
        if (row) row.memo = args?.memo ?? "";
        return row ?? existing;
      }
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

describe("notes import dialog", () => {
  it("adds a bundled template and skips a duplicate title", async () => {
    render(<Notes />);
    fireEvent.click(await screen.findByRole("button", { name: "追加" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "ひな形から作る" }));
    expect(screen.getByRole("dialog", { name: "ひな形から作る" })).toBeTruthy();
    expect(screen.getByText("同名あり")).toBeTruthy();
    fireEvent.click(screen.getByLabelText("【手順】時系列表の作り方"));
    fireEvent.click(screen.getByLabelText("【手順】契約書レビュー整理ノート"));
    fireEvent.click(screen.getByRole("button", { name: "選んだひな形を追加" }));
    await waitFor(() => {
      expect(screen.getByText("1件のひな形を追加しました（1件は同名のため追加しませんでした）")).toBeTruthy();
    });
    expect(created).toHaveLength(1);
    expect(created[0].title).toBe("【手順】契約書レビュー整理ノート");
    expect(created[0].memo).toContain("read_note");
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "update_note_memo",
      expect.objectContaining({ id: "n1" }),
    );
  });

  it("imports markdown files and strips a leading heading", async () => {
    render(<Notes />);
    fireEvent.click(await screen.findByRole("button", { name: "追加" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "ファイルを取り込む" }));
    expect(screen.getByRole("dialog", { name: "ファイルを取り込む" })).toBeTruthy();
    const input = screen.getByLabelText("取り込むファイル") as HTMLInputElement;
    const file = new File(["# 打合せメモ\n\n本文です。"], "打合せメモ.md", {
      type: "text/markdown",
    });
    fireEvent.change(input, { target: { files: [file] } });
    await waitFor(() => {
      expect(screen.getByText("1件のノートを取り込みました")).toBeTruthy();
    });
    expect(created).toHaveLength(1);
    expect(created[0].title).toBe("打合せメモ");
    expect(created[0].memo.trim()).toBe("本文です。");
  });
});

describe("notes import dialog Esc", () => {
  it("closes only the dialog and returns focus to the button that opened it", async () => {
    const behind = vi.fn();
    document.addEventListener("keydown", behind);
    render(<Notes />);
    const trigger = await screen.findByRole("button", { name: "追加" });
    trigger.focus();
    fireEvent.click(trigger);
    fireEvent.click(screen.getByRole("menuitem", { name: "ひな形から作る" }));
    const dialog = screen.getByRole("dialog", { name: "ひな形から作る" });

    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "ひな形から作る" })).toBeNull();
    expect(document.activeElement).toBe(trigger);
    expect(behind).not.toHaveBeenCalled();
    document.removeEventListener("keydown", behind);
  });
});
