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
  searchEnabled: true,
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
        return { fontSize: 14, llmMaxContextTokens: 131_072, searxngUrl: "", searchMode: "local" };
      case "llm_thinking_budget":
        return { state: "unset" };
      case "llm_active_model":
        return "local-model";
      case "llm_list_threads":
        return [thread];
      case "llm_get_active_thread":
        return thread;
      case "llm_list_messages":
        return [];
      case "llm_list_sources":
      case "list_notes":
      case "routine_pending_runs":
        return [];
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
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

describe("chat window keys", () => {
  it("focuses conversation search with Ctrl+F and starts rename with F2", async () => {
    render(<Chat />);
    await screen.findByRole("button", { name: "契約の相談" });
    await waitFor(() => {
      expect(document.querySelector(".chat-thread-item.active")).toBeTruthy();
    });
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(document.activeElement).toBe(screen.getByRole("searchbox", { name: "会話を検索" }));
    fireEvent.keyDown(window, { key: "F2" });
    expect(document.querySelector(".chat-rename")).toBeTruthy();
  });

  it("ignores F2 while the IME is composing and leaves Ctrl+Alt+C alone", async () => {
    render(<Chat />);
    await screen.findByRole("button", { name: "契約の相談" });
    fireEvent.keyDown(window, { key: "F2", isComposing: true, keyCode: 229 });
    expect(document.querySelector(".chat-rename")).toBeNull();
    fireEvent.keyDown(window, { key: "c", ctrlKey: true, altKey: true });
    expect(document.querySelector(".chat-rename")).toBeNull();
  });

  it("ignores F2 while typing in the composer", async () => {
    render(<Chat />);
    const composer = await screen.findByPlaceholderText("メッセージを入力（Enter で送信、Shift+Enter で改行）");
    fireEvent.keyDown(composer, { key: "F2" });
    expect(document.querySelector(".chat-rename")).toBeNull();
  });

  it("expands the collapsed sidebar before focusing search or renaming", async () => {
    render(<Chat />);
    await screen.findByRole("button", { name: "契約の相談" });
    await waitFor(() => {
      expect(document.querySelector(".chat-thread-item.active")).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: "会話一覧を隠す" }));
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(screen.getByRole("button", { name: "会話一覧を隠す" })).toBeTruthy();
    expect(document.activeElement).toBe(screen.getByRole("searchbox", { name: "会話を検索" }));
    fireEvent.click(screen.getByRole("button", { name: "会話一覧を隠す" }));
    fireEvent.keyDown(window, { key: "F2" });
    expect(screen.getByRole("button", { name: "会話一覧を隠す" })).toBeTruthy();
    expect(document.querySelector(".chat-rename")).toBeTruthy();
  });
});
