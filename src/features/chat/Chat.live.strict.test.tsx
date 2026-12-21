import { StrictMode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";

type Handler = (event: { payload: unknown }) => void;

// listen() resolves on a later turn, like Tauri. StrictMode's mount -> cleanup ->
// remount can run before that, so handlers are kept in a list instead of one slot.
const { mockInvoke, listeners } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, Handler[]>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, cb: Handler) =>
    new Promise<() => void>((resolve) => {
      queueMicrotask(() => {
        const list = listeners.get(name) ?? [];
        list.push(cb);
        listeners.set(name, list);
        resolve(() => {
          const current = listeners.get(name);
          if (!current) return;
          const next = current.filter((handler) => handler !== cb);
          if (next.length === 0) listeners.delete(name);
          else listeners.set(name, next);
        });
      });
    }),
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

const userMessage = {
  id: "m1",
  threadId: thread.id,
  role: "user",
  content: "最初の質問",
  createdAt: 1,
};

const strictListeners = [
  "llm-chat-delta",
  "llm-chat-error",
  "llm-sources-updated",
  "llm-ocr-status",
] as const;

function streamingText(): string {
  const body = document.querySelector(".chat-msg.assistant.streaming .chat-msg-body");
  return (body?.textContent ?? "").replace(/\s+/g, "");
}

function listenerCount(name: (typeof strictListeners)[number]): number {
  return listeners.get(name)?.length ?? 0;
}

async function emitDelta(text: string) {
  const handlers = [...(listeners.get("llm-chat-delta") ?? [])];
  if (handlers.length === 0) throw new Error("llm-chat-delta is not listening");
  await act(async () => {
    for (const handler of handlers) {
      handler({
        payload: { requestId: "req-1", threadId: thread.id, text, kind: "content" },
      });
    }
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 90));
  });
}

beforeEach(() => {
  listeners.clear();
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
        return [{ ...userMessage }];
      case "llm_list_sources":
        return [];
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "llm_send":
        return new Promise(() => {});
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

describe("StrictMode streaming", () => {
  it("keeps one listener per chat event and applies each token once", async () => {
    const view = render(
      <StrictMode>
        <Chat />
      </StrictMode>,
    );
    await screen.findByRole("button", { name: "再送" });
    for (const name of strictListeners) {
      await waitFor(() => {
        expect([name, listenerCount(name)]).toEqual([name, 1]);
      });
    }

    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("テスト");
    await emitDelta("メッセージ");

    await waitFor(() => {
      expect(streamingText()).toBe("テストメッセージ");
    });

    view.unmount();
    for (const name of strictListeners) {
      expect([name, listenerCount(name)]).toEqual([name, 0]);
    }
  });

  it("still renders stream deltas after StrictMode remounts the chat", async () => {
    render(
      <StrictMode>
        <Chat />
      </StrictMode>,
    );
    await screen.findByRole("button", { name: "再送" });
    await waitFor(() => {
      expect(listenerCount("llm-chat-delta")).toBe(1);
    });
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("再マウント後");
    await waitFor(() => {
      expect(streamingText()).toBe("再マウント後");
    });
  });
});
