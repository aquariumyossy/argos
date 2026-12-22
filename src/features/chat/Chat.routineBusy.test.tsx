import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";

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

vi.mock("mermaid", () => ({
  default: {
    initialize: () => {},
    render: async () => ({ svg: "<svg></svg>" }),
  },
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

beforeEach(() => {
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "is_app_ready":
        return true;
      case "get_settings":
        return {
          fontSize: 14,
          llmMaxContextTokens: 131_072,
          searxngUrl: "",
          searchMode: "local",
        };
      case "llm_thinking_budget":
        return { state: "unset" };
      case "llm_list_threads":
        return [thread];
      case "llm_get_active_thread":
        return thread;
      case "llm_list_messages":
        return [
          { id: "u1", threadId: thread.id, role: "user", content: "前の質問", createdAt: 1 },
          { id: "a1", threadId: thread.id, role: "assistant", content: "前の答えです。", createdAt: 2 },
        ];
      case "llm_list_sources":
        return [];
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "list_notes":
        return [];
      case "get_active_note":
        return null;
      case "get_note_review":
        return null;
      case "llm_send":
        throw "行動予定を実行中です。完了してから送信してください。";
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

describe("routine busy send", () => {
  it("does not cancel a running routine when chat send is refused", async () => {
    render(<Chat />);
    await screen.findByText("前の答えです。");
    const box = screen.getByPlaceholderText("メッセージを入力（Enter で送信、Shift+Enter で改行）");
    fireEvent.change(box, { target: { value: "続きを教えて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    expect(
      await screen.findByText("行動予定を実行中です。完了してから送信してください。"),
    ).toBeTruthy();
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("llm_send", expect.anything());
    });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "llm_cancel")).toBe(false);
  });
});
