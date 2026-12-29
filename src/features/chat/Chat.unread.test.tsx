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
    isFocused: async () => true,
    isVisible: async () => true,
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

const threads = [
  { id: "thread-a", title: "会話A", pathPrefix: "", noteId: "", sortOrder: 0, createdAt: 1, updatedAt: 1 },
  { id: "thread-b", title: "会話B", pathPrefix: "", noteId: "", sortOrder: 1, createdAt: 2, updatedAt: 2 },
];

function mockChat() {
  mockInvoke.mockImplementation(async (cmd: string, args?: { threadId?: string; id?: string }) => {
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
        return threads;
      case "llm_get_active_thread":
        return threads[0];
      case "llm_set_active_thread": {
        const id = args?.id ?? "";
        return threads.find((row) => row.id === id) ?? threads[0];
      }
      case "llm_list_messages":
      case "llm_list_sources":
      case "list_notes":
        return [];
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "list_folders":
        return [];
      case "routine_pending_count":
        return 0;
      case "chat_unread_snapshot":
        return { count: 1, threadIds: ["thread-b"] };
      case "chat_report_viewport":
      case "chat_clear_unread_thread":
        return null;
      default:
        return null;
    }
  });
}

describe("Chat unread indicators", () => {
  beforeEach(() => {
    mockChat();
  });

  afterEach(() => {
    cleanup();
    mockInvoke.mockReset();
  });

  it("shows an unread dot on unread thread rows", async () => {
    render(<Chat />);
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "会話B" })).toBeTruthy();
    });
    const row = screen.getByRole("button", { name: "会話B" }).closest("li");
    expect(row?.querySelector(".chat-thread-unread")).toBeTruthy();
  });

  it("clears unread when another thread is selected", async () => {
    render(<Chat />);
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "会話B" })).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: "会話B" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("chat_clear_unread_thread", {
        threadId: "thread-b",
      });
    });
  });

  it("clears unread when clicking the already-active thread", async () => {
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
          return threads;
        case "llm_get_active_thread":
          return threads[0];
        case "llm_list_messages":
        case "llm_list_sources":
        case "list_notes":
          return [];
        case "llm_context_meter":
          return 10;
        case "consume_chat_shortcut_focus":
          return false;
        case "list_folders":
          return [];
        case "routine_pending_count":
          return 0;
        case "chat_unread_snapshot":
          return { count: 1, threadIds: ["thread-a"] };
        case "chat_report_viewport":
        case "chat_clear_unread_thread":
          return null;
        default:
          return null;
      }
    });
    render(<Chat />);
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "会話A" })).toBeTruthy();
    });
    fireEvent.click(screen.getByRole("button", { name: "会話A" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("chat_clear_unread_thread", {
        threadId: "thread-a",
      });
    });
  });
});