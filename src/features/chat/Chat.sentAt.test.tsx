import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";
import { formatChatSentAt } from "./chatSentAt";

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

const thread = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

type Row = {
  id: string;
  threadId: string;
  role: string;
  content: string;
  createdAt: number;
};

const storedAt = Math.floor(new Date(2026, 11, 10, 13, 16, 0).getTime() / 1000);
let messages: Row[] = [];
let releaseSend: () => void = () => {};

function sentAtBesideResend(content: string): HTMLTimeElement {
  const prompt = screen.getByText(content).closest("article");
  if (!(prompt instanceof HTMLElement)) throw new Error(`missing prompt ${content}`);
  const resend = prompt.querySelector("button.chat-tpl");
  if (!(resend instanceof HTMLButtonElement) || resend.textContent !== "再送") {
    throw new Error(`missing resend for ${content}`);
  }
  const stamp = resend.previousElementSibling;
  if (!(stamp instanceof HTMLTimeElement)) throw new Error(`missing timestamp for ${content}`);
  return stamp;
}

beforeEach(() => {
  messages = [];
  releaseSend = () => {};
  listeners.clear();
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: { content?: string }) => {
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
        return messages.map((row) => ({ ...row }));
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
          releaseSend = () => {
            const sent: Row = {
              id: "u-new",
              threadId: thread.id,
              role: "user",
              content: args?.content ?? "",
              createdAt: Math.floor(Date.now() / 1000),
            };
            messages = [
              ...messages,
              sent,
              {
                id: "a-new",
                threadId: thread.id,
                role: "assistant",
                content: "受け取りました。",
                createdAt: sent.createdAt + 1,
              },
            ];
            resolve({
              thread,
              userMessage: sent,
              assistantMessage: messages[messages.length - 1],
              cancelled: false,
              error: null,
            });
          };
        });
      default:
        return null;
    }
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  cleanup();
});

describe("user prompt sent time", () => {
  it("shows a stored prompt time immediately left of 再送", async () => {
    messages = [
      {
        id: "u1",
        threadId: thread.id,
        role: "user",
        content: "保存済みの質問",
        createdAt: storedAt,
      },
    ];
    render(<Chat />);
    await screen.findByRole("button", { name: "再送" });
    const stamp = sentAtBesideResend("保存済みの質問");
    expect(stamp.textContent).toBe(formatChatSentAt(storedAt));
    expect(stamp.textContent).toBe("12/10 13:16");
    expect(stamp.getAttribute("dateTime")).toBe(new Date(storedAt * 1000).toISOString());
    expect(screen.queryByText("Invalid Date")).toBeNull();
  });

  it("shows a newly sent prompt time without flashing Invalid Date", async () => {
    const now = new Date(2026, 11, 21, 9, 4, 0);
    vi.spyOn(Date, "now").mockReturnValue(now.getTime());
    messages = [
      {
        id: "u1",
        threadId: thread.id,
        role: "user",
        content: "保存済みの質問",
        createdAt: storedAt,
      },
    ];
    render(<Chat />);
    await screen.findByText("保存済みの質問");

    fireEvent.change(screen.getByPlaceholderText("メッセージを入力（Enter で送信、Shift+Enter で改行）"), {
      target: { value: "いま送った質問" },
    });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await screen.findByText("いま送った質問");
    const optimistic = sentAtBesideResend("いま送った質問");
    expect(optimistic.textContent).toBe("12/21 09:04");
    expect(screen.queryByText("Invalid Date")).toBeNull();

    releaseSend();
    await screen.findByText("受け取りました。");
    await waitFor(() => {
      expect(sentAtBesideResend("いま送った質問").textContent).toBe("12/21 09:04");
    });
    expect(sentAtBesideResend("保存済みの質問").textContent).toBe("12/10 13:16");
    expect(screen.queryByText("Invalid Date")).toBeNull();
  });

  it("hides the clock when a stored timestamp is unusable", async () => {
    messages = [
      {
        id: "u1",
        threadId: thread.id,
        role: "user",
        content: "時刻のない質問",
        createdAt: Number.NaN,
      },
    ];
    render(<Chat />);
    await screen.findByRole("button", { name: "再送" });
    const prompt = screen.getByText("時刻のない質問").closest("article");
    expect(prompt?.querySelector("time")).toBeNull();
    expect(screen.queryByText("Invalid Date")).toBeNull();
  });
});
