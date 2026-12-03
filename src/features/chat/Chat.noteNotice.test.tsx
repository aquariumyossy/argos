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

const noteId = "01234567-89ab-4def-8123-456789abcdef";

const thread = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "note-1",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

const freshThread = {
  id: "thread-b",
  title: "",
  pathPrefix: "",
  noteId: "",
  sortOrder: 1,
  createdAt: 3,
  updatedAt: 3,
};

const toolContent = [
  "ノート『事件メモ』のメモ全体を置き換えました。id=" + noteId + "。反映済みです。",
  `[[argos-note]]\t${noteId}\t事件メモ`,
  `argos://note/${noteId}`,
].join("\n");

const messages = [
  {
    id: "m1",
    threadId: thread.id,
    role: "user",
    content: "メモして",
    createdAt: 1,
  },
  {
    id: "t1",
    threadId: thread.id,
    role: "tool",
    toolName: "write_note",
    content: toolContent,
    createdAt: 2,
  },
  {
    id: "a1",
    threadId: thread.id,
    role: "assistant",
    content: `書きました。[事件メモ](argos://note/${noteId})`,
    createdAt: 3,
  },
];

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
        return messages;
      case "llm_list_sources":
        return [];
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "get_note_review":
        return {
          noteId: "note-1",
          noteTitle: "事件メモ",
          hasReview: true,
          base: "元\n",
          memo: "新しい\n",
          baseLen: 2,
          memoLen: 4,
          hunks: [],
          heavyDelete: false,
        };
      case "llm_create_thread":
        return freshThread;
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

describe("chat note open button", () => {
  it("opens the written note from the answer and drops it when a new chat starts", async () => {
    render(<Chat />);
    const open = await screen.findByRole("button", { name: "ノート『事件メモ』を開く" });
    expect(screen.queryByText(/を更新しました/)).toBeNull();
    expect(screen.queryByRole("button", { name: "ノートで開く" })).toBeNull();
    expect(mockInvoke).not.toHaveBeenCalledWith("get_note_review", expect.anything());

    fireEvent.click(open);
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("set_active_note", { id: noteId });
      expect(mockInvoke).toHaveBeenCalledWith("show_notes_window");
    });

    fireEvent.click(screen.getByRole("button", { name: "事件メモ" }));
    await vi.waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("set_active_note", { id: noteId });
    });
    expect(document.querySelector('a[href^="argos:"]')).toBeNull();
    expect(screen.queryByText(/\[\[argos-note\]\]/)).toBeNull();
    expect(screen.getByText(/置き換えました/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    await vi.waitFor(() => {
      expect(screen.queryByRole("button", { name: "ノート『事件メモ』を開く" })).toBeNull();
    });
    expect(screen.queryByText(/を更新しました/)).toBeNull();
  });
});
