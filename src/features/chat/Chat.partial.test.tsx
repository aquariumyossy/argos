import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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

const user = {
  id: "m-user",
  threadId: thread.id,
  role: "user",
  content: "解除条件は？",
  createdAt: 2,
};

describe("partial answers and error retry", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it("keeps a stopped partial answer and offers 再送 on the error line", async () => {
    let messages: Array<Record<string, unknown>> = [];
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
          return messages;
        case "llm_list_sources":
        case "list_notes":
        case "routine_pending_runs":
          return [];
        case "llm_context_meter":
          return 10;
        case "consume_chat_shortcut_focus":
          return false;
        case "list_folders":
          return [{ id: 1, path: "C:\\cases" }];
        case "llm_send": {
          const assistant = {
            id: "m-partial",
            threadId: thread.id,
            role: "assistant",
            content: "途中までの回答",
            createdAt: 3,
            kind: "stopped",
          };
          messages = [user, assistant];
          return {
            thread,
            userMessage: user,
            assistantMessage: assistant,
            cancelled: true,
            error: null,
          };
        }
        default:
          return null;
      }
    });

    render(<Chat />);
    const box = await screen.findByPlaceholderText("メッセージを入力（Enter で送信、Shift+Enter で改行）");
    fireEvent.change(box, { target: { value: "解除条件は？" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    expect(await screen.findByText("途中までの回答")).toBeTruthy();
    expect(screen.getByText("途中で停止")).toBeTruthy();
    expect(screen.getByText("生成を停止しました。")).toBeTruthy();
    const retries = screen.getAllByRole("button", { name: "再送" });
    expect(retries.length).toBeGreaterThanOrEqual(2);
  });

  it("keeps an interrupted partial answer and resends the same prompt", async () => {
    let messages: Array<Record<string, unknown>> = [user];
    const sends: Array<{ content?: string; reuse?: boolean }> = [];
    mockInvoke.mockImplementation(async (cmd: string, args?: { content?: string; reuse?: boolean }) => {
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
          return messages;
        case "llm_list_sources":
        case "list_notes":
        case "routine_pending_runs":
          return [];
        case "llm_context_meter":
          return 10;
        case "consume_chat_shortcut_focus":
          return false;
        case "list_folders":
          return [{ id: 1, path: "C:\\cases" }];
        case "llm_send": {
          sends.push({ content: args?.content, reuse: args?.reuse });
          if (sends.length === 1) {
            const assistant = {
              id: "m-partial",
              threadId: thread.id,
              role: "assistant",
              content: "書きかけの本文",
              createdAt: 3,
              kind: "interrupted",
            };
            messages = [user, assistant];
            return {
              thread,
              userMessage: user,
              assistantMessage: assistant,
              cancelled: false,
              error: "接続が切れました。",
            };
          }
          const assistant = {
            id: "m-done",
            threadId: thread.id,
            role: "assistant",
            content: "送り直した回答",
            createdAt: 4,
          };
          messages = [user, assistant];
          return {
            thread,
            userMessage: user,
            assistantMessage: assistant,
            cancelled: false,
            error: null,
          };
        }
        default:
          return null;
      }
    });

    render(<Chat />);
    expect(await screen.findByText("解除条件は？")).toBeTruthy();
    const box = screen.getByPlaceholderText("メッセージを入力（Enter で送信、Shift+Enter で改行）");
    fireEvent.change(box, { target: { value: "解除条件は？" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    expect(await screen.findByText("書きかけの本文")).toBeTruthy();
    expect(screen.getByText("途中で中断")).toBeTruthy();
    expect(screen.getByText("接続が切れました。")).toBeTruthy();
    const errorRetry = document.querySelector(".chat-error-retry");
    expect(errorRetry).toBeTruthy();
    fireEvent.click(errorRetry!);
    expect(await screen.findByText("送り直した回答")).toBeTruthy();
    expect(sends[1]).toEqual({ content: "解除条件は？", reuse: true });
    expect(screen.queryByText("書きかけの本文")).toBeNull();
  });
});
