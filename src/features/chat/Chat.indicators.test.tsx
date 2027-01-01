import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";
import { CHAT_STALL_LABEL, CHAT_STALL_MS } from "./chatStall";
import { SUBAGENT_WORKING_LABEL } from "./chatSubagent";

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

vi.mock("mermaid", () => ({
  default: {
    initialize: () => {},
    render: async () => ({ svg: "<svg></svg>" }),
  },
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
  writeText: vi.fn(async () => {}),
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

const originalUser = {
  id: "m1",
  threadId: "thread-a",
  role: "user",
  content: "最初の質問",
  createdAt: 1,
};

let messagesA = [originalUser];
let releaseSend: () => void = () => {};

async function emitDelta(text: string, kind: string) {
  const handler = listeners.get("llm-chat-delta");
  if (!handler) throw new Error("llm-chat-delta is not listening");
  await act(async () => {
    handler({
      payload: { requestId: "req-1", threadId: threadA.id, text, kind },
    });
  });
}

async function startReply() {
  render(<Chat />);
  await screen.findByRole("button", { name: "コピー" });
  fireEvent.click(screen.getByRole("button", { name: "再送" }));
  await screen.findByText("生成中…");
}

beforeEach(() => {
  messagesA = [originalUser];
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
        return [threadA, threadB];
      case "llm_get_active_thread":
        return threadA;
      case "llm_set_active_thread":
        return args?.id === threadB.id ? threadB : threadA;
      case "llm_list_messages":
        return (args?.threadId === threadB.id
          ? [{ id: "mb", threadId: "thread-b", role: "user", content: "別スレッドの発言", createdAt: 1 }]
          : messagesA
        ).map((row) => ({ ...row }));
      case "llm_list_sources":
        return [];
      case "llm_context_meter":
        return 100;
      case "llm_send":
        return new Promise((resolve) => {
          releaseSend = () => {
            messagesA = [
              originalUser,
              {
                id: "m-asst",
                threadId: "thread-a",
                role: "assistant",
                content: "完成した回答",
                createdAt: 3,
              },
            ];
            resolve({
              thread: threadA,
              userMessage: originalUser,
              assistantMessage: messagesA[1],
              cancelled: Boolean(args?.cancelled),
              error: null,
            });
          };
        });
      case "llm_cancel":
        return null;
      default:
        return null;
    }
  });
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
});

describe("chat quiet indicators", () => {
  it("shows the subagent line while delegated work is in the live hint and hides it after", async () => {
    await startReply();
    expect(screen.queryByText(SUBAGENT_WORKING_LABEL)).toBeNull();

    await emitDelta("delegate_subagent…", "tool");
    expect(screen.queryByText(SUBAGENT_WORKING_LABEL)).toBeNull();

    await emitDelta("サブエージェント（調査）: search_index…", "tool");
    expect(screen.getByText(SUBAGENT_WORKING_LABEL)).toBeTruthy();

    await emitDelta("回答を書いています…", "status");
    expect(screen.queryByText(SUBAGENT_WORKING_LABEL)).toBeNull();

    await emitDelta("調べた結果です。", "content");
    expect(screen.queryByText(SUBAGENT_WORKING_LABEL)).toBeNull();

    await act(async () => {
      releaseSend();
    });
    expect(screen.queryByText(SUBAGENT_WORKING_LABEL)).toBeNull();
  });

  it("hides the subagent line when the reply errors or is cancelled", async () => {
    await startReply();
    await emitDelta("サブエージェント（作業）…", "tool");
    expect(screen.getByText(SUBAGENT_WORKING_LABEL)).toBeTruthy();

    const error = listeners.get("llm-chat-error");
    await act(async () => {
      error?.({ payload: { threadId: threadA.id, message: "失敗しました" } });
      releaseSend();
    });
    expect(screen.queryByText(SUBAGENT_WORKING_LABEL)).toBeNull();

    cleanup();
    listeners.clear();
    messagesA = [originalUser];
    await startReply();
    await emitDelta("サブエージェント（作業）…", "tool");
    expect(screen.getByText(SUBAGENT_WORKING_LABEL)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "停止" }));
    await act(async () => {
      releaseSend();
    });
    expect(screen.queryByText(SUBAGENT_WORKING_LABEL)).toBeNull();
  });

  it("shows the stall notice after silence and clears it when progress resumes or the reply ends", async () => {
    render(<Chat />);
    await screen.findByRole("button", { name: "コピー" });
    vi.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.queryByText(CHAT_STALL_LABEL)).toBeNull();

    await act(async () => {
      vi.advanceTimersByTime(CHAT_STALL_MS + 1000);
    });
    expect(screen.getByText(CHAT_STALL_LABEL)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "再試行" })).toBeNull();

    await emitDelta("", "heartbeat");
    expect(screen.queryByText(CHAT_STALL_LABEL)).toBeNull();
    expect(screen.queryByText("生成中…")).toBeTruthy();

    await emitDelta("途中です。", "content");
    expect(screen.queryByText(CHAT_STALL_LABEL)).toBeNull();

    await act(async () => {
      vi.advanceTimersByTime(CHAT_STALL_MS);
    });
    expect(screen.getByText(CHAT_STALL_LABEL)).toBeTruthy();

    await act(async () => {
      releaseSend();
    });
    expect(screen.queryByText(CHAT_STALL_LABEL)).toBeNull();
  });

  it("does not show a stall on another thread, and a heartbeat clears it during subagent or status waits", async () => {
    render(<Chat />);
    await screen.findByRole("button", { name: "コピー" });
    vi.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await act(async () => {
      await Promise.resolve();
    });

    await emitDelta("サブエージェント（調査）…", "tool");
    await emitDelta("", "heartbeat");
    await act(async () => {
      vi.advanceTimersByTime(CHAT_STALL_MS + 1000);
    });
    expect(screen.getByText(SUBAGENT_WORKING_LABEL)).toBeTruthy();
    expect(screen.getByText(CHAT_STALL_LABEL)).toBeTruthy();

    await emitDelta("", "heartbeat");
    expect(screen.queryByText(CHAT_STALL_LABEL)).toBeNull();

    await emitDelta("会話が長くなったため、古いやり取りを要約しています…", "status");
    await emitDelta("", "heartbeat");
    await act(async () => {
      vi.advanceTimersByTime(CHAT_STALL_MS + 1000);
    });
    expect(screen.getByText(CHAT_STALL_LABEL)).toBeTruthy();

    await emitDelta("", "heartbeat");
    expect(screen.queryByText(CHAT_STALL_LABEL)).toBeNull();

    await emitDelta("途中です。", "content");
    await act(async () => {
      vi.advanceTimersByTime(CHAT_STALL_MS + 1000);
    });
    expect(screen.getByText(CHAT_STALL_LABEL)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.queryByText(CHAT_STALL_LABEL)).toBeNull();

    await act(async () => {
      releaseSend();
    });
  });
});
