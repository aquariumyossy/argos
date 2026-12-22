import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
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
  kind?: string;
  elapsedMs?: number;
  generatedTokens?: number;
  tokensEstimated?: boolean;
  decodeMs?: number | null;
};

let messages: Row[] = [];
let releaseSend: () => void = () => {};

beforeEach(() => {
  messages = [];
  releaseSend = () => {};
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
            resolve({
              thread,
              userMessage: messages.find((row) => row.role === "user") ?? null,
              assistantMessage:
                [...messages].reverse().find((row) => row.role === "assistant") ?? null,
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
  cleanup();
});

async function renderChat(readyText: string) {
  render(<Chat />);
  await screen.findByText(readyText);
}

describe("answer metrics footer", () => {
  it("shows actual TPS under one minute and estimated TPS over one minute", async () => {
    messages = [
      { id: "u1", threadId: thread.id, role: "user", content: "短い質問", createdAt: 1 },
      {
        id: "a1",
        threadId: thread.id,
        role: "assistant",
        content: "短い答えです。",
        createdAt: 2,
        elapsedMs: 12_000,
        generatedTokens: 660,
        tokensEstimated: false,
      },
      { id: "u2", threadId: thread.id, role: "user", content: "長い質問", createdAt: 3 },
      {
        id: "a2",
        threadId: thread.id,
        role: "assistant",
        content: "長い答えです。",
        createdAt: 4,
        elapsedMs: 83_000,
        generatedTokens: 3528,
        tokensEstimated: true,
      },
    ];
    await renderChat("短い答えです。");
    expect(screen.getByText("12秒 ・ 55.0 tok/s")).toBeTruthy();
    expect(screen.getByText("1分23秒 ・ 約42.5 tok/s")).toBeTruthy();
  });

  it("uses decode time for tok/s and keeps wall-clock seconds on the left", async () => {
    messages = [
      { id: "u1", threadId: thread.id, role: "user", content: "質問", createdAt: 1 },
      {
        id: "a1",
        threadId: thread.id,
        role: "assistant",
        content: "デコード速度の答えです。",
        createdAt: 2,
        elapsedMs: 14_000,
        generatedTokens: 128,
        tokensEstimated: false,
        decodeMs: 4_000,
      },
    ];
    await renderChat("デコード速度の答えです。");
    expect(screen.getByText("14秒 ・ 32.0 tok/s")).toBeTruthy();
  });

  it("hides the footer on legacy answers, notices, and hidden quick rows", async () => {
    messages = [
      { id: "u1", threadId: thread.id, role: "user", content: "質問", createdAt: 1 },
      {
        id: "q1",
        threadId: thread.id,
        role: "assistant",
        content: "確認します。",
        createdAt: 2,
        kind: "quick",
        elapsedMs: 12_000,
        generatedTokens: 660,
      },
      {
        id: "a1",
        threadId: thread.id,
        role: "assistant",
        content: "昔の答えです。",
        createdAt: 3,
      },
      {
        id: "n1",
        threadId: thread.id,
        role: "assistant",
        content: "案内です。",
        createdAt: 4,
        kind: "notice",
        elapsedMs: 12_000,
        generatedTokens: 660,
      },
    ];
    render(<Chat />);
    await screen.findByText("昔の答えです。");
    expect(screen.queryByText(/tok\/s/)).toBeNull();
  });

  it("hides the footer while the answer is still streaming", async () => {
    messages = [
      { id: "u1", threadId: thread.id, role: "user", content: "質問", createdAt: 1 },
      {
        id: "a1",
        threadId: thread.id,
        role: "assistant",
        content: "前の答えです。",
        createdAt: 2,
        elapsedMs: 12_000,
        generatedTokens: 660,
      },
    ];
    await renderChat("前の答えです。");
    expect(screen.getByText("12秒 ・ 55.0 tok/s")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const streaming = document.querySelector(".chat-msg.assistant.streaming");
    expect(streaming).toBeTruthy();
    expect(streaming?.textContent).not.toMatch(/tok\/s/);
    await act(async () => {
      releaseSend();
    });
  });
});
