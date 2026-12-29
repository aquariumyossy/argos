import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";

type Handler = (event: { payload: unknown }) => void;

const { mockInvoke, listeners } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, Handler>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: Handler) => {
    listeners.set(name, cb);
    return () => {
      if (listeners.get(name) === cb) listeners.delete(name);
    };
  },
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

const threadA = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

const threadB = {
  id: "thread-b",
  title: "別の会話",
  pathPrefix: "",
  noteId: "",
  sortOrder: 1,
  createdAt: 1,
  updatedAt: 1,
};

const posted = {
  id: "routine-result",
  threadId: threadA.id,
  role: "assistant",
  content: "【行動予定: 毎朝の確認】（2026-12-22 16:38）\n新着が1件あります。",
  createdAt: 3,
};

let threads = [threadA, threadB];
let active = threadA;
let messagesA = [
  { id: "u1", threadId: threadA.id, role: "user", content: "前の質問", createdAt: 1 },
  { id: "a1", threadId: threadA.id, role: "assistant", content: "前の答えです。", createdAt: 2 },
];
const messagesB = [
  { id: "ub", threadId: threadB.id, role: "user", content: "別スレッドの発言", createdAt: 1 },
];
let releaseSend: () => void = () => {};

beforeEach(() => {
  threads = [threadA, threadB];
  active = threadA;
  messagesA = [
    { id: "u1", threadId: threadA.id, role: "user", content: "前の質問", createdAt: 1 },
    { id: "a1", threadId: threadA.id, role: "assistant", content: "前の答えです。", createdAt: 2 },
  ];
  releaseSend = () => {};
  listeners.clear();
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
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
        return threads.map((row) => ({ ...row }));
      case "llm_get_active_thread":
        return active;
      case "llm_set_active_thread":
        active = args?.id === threadB.id ? threadB : threadA;
        return active;
      case "llm_list_messages":
        return (args?.threadId === threadB.id ? messagesB : messagesA).map((row) => ({ ...row }));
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
        return new Promise((resolve) => {
          releaseSend = () =>
            resolve({
              thread: threadA,
              assistant: { id: "a2", threadId: threadA.id, role: "assistant", content: "続きです。" },
            });
        });
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

async function emitRoutineResult(threadId: string) {
  const handler = listeners.get("llm-chat-thread-updated");
  if (!handler) throw new Error("llm-chat-thread-updated is not listening");
  await act(async () => {
    handler({ payload: { threadId } });
  });
}

describe("routine chat result", () => {
  it("refreshes the open thread and keeps the unsent draft", async () => {
    render(<Chat />);
    await screen.findByText("前の答えです。");
    const box = screen.getByPlaceholderText("メッセージを入力（Enter で送信、Shift+Enter で改行）");
    fireEvent.change(box, { target: { value: "書きかけの下書き" } });

    messagesA = [...messagesA, posted];
    threads = [{ ...threadA, updatedAt: 9, sortOrder: -1 }, threadB];
    await emitRoutineResult(threadA.id);

    expect(await screen.findByText(/【行動予定: 毎朝の確認】/)).toBeTruthy();
    expect((box as HTMLTextAreaElement).value).toBe("書きかけの下書き");
    expect(screen.getByText("前の答えです。")).toBeTruthy();
  });

  it("does not switch away from another open thread", async () => {
    render(<Chat />);
    await screen.findByText("前の答えです。");
    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    expect(await screen.findByText("別スレッドの発言")).toBeTruthy();

    messagesA = [...messagesA, posted];
    threads = [{ ...threadA, updatedAt: 9, sortOrder: -1 }, threadB];
    await emitRoutineResult(threadA.id);

    await waitFor(() => {
      expect(mockInvoke.mock.calls.filter((call) => call[0] === "llm_list_threads").length).toBeGreaterThan(
        1,
      );
    });
    expect(screen.getByText("別スレッドの発言")).toBeTruthy();
    expect(screen.queryByText(/【行動予定: 毎朝の確認】/)).toBeNull();
  });

  it("does not reload messages while a reply is streaming", async () => {
    render(<Chat />);
    await screen.findByText("前の答えです。");
    const box = screen.getByPlaceholderText("メッセージを入力（Enter で送信、Shift+Enter で改行）");
    fireEvent.change(box, { target: { value: "続きを教えて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("llm_send", expect.anything());
    });
    const listedBefore = mockInvoke.mock.calls.filter((call) => call[0] === "llm_list_messages").length;

    messagesA = [...messagesA, posted];
    await emitRoutineResult(threadA.id);

    await waitFor(() => {
      expect(mockInvoke.mock.calls.filter((call) => call[0] === "llm_list_threads").length).toBeGreaterThan(
        1,
      );
    });
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "llm_list_messages").length).toBe(
      listedBefore,
    );
    expect(screen.queryByText(/【行動予定: 毎朝の確認】/)).toBeNull();
    releaseSend();
  });
});
