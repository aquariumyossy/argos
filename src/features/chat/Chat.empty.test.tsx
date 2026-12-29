import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";

type Handler = (event: { payload: unknown }) => void;

const { mockInvoke, listeners, focusHandlers } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, Handler>(),
  focusHandlers: [] as Array<(event: { payload: boolean }) => void>,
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
    onFocusChanged: async (cb: (event: { payload: boolean }) => void) => {
      focusHandlers.push(cb);
      return () => {};
    },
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

const created = {
  id: "thread-new",
  title: "",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 1,
};

function mockChat(folders: Array<{ id: number; path: string }>, model = "") {
  let messages: Array<{
    id: string;
    threadId: string;
    role: string;
    content: string;
    createdAt: number;
  }> = [];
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
      case "llm_active_model":
        return model;
      case "llm_list_threads":
        return [];
      case "llm_get_active_thread":
        return null;
      case "llm_list_messages":
        return messages;
      case "llm_list_sources":
      case "list_notes":
        return [];
      case "routine_pending_runs":
        return [];
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "list_folders":
        return folders;
      case "llm_create_thread":
        return created;
      case "llm_send": {
        const user = {
          id: "m1",
          threadId: created.id,
          role: "user",
          content: args?.content ?? "",
          createdAt: 2,
        };
        const assistant = {
          id: "m2",
          threadId: created.id,
          role: "assistant",
          content: "案内します。",
          createdAt: 3,
        };
        messages = [user, assistant];
        return {
          thread: created,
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
}

describe("empty chat", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    listeners.clear();
    focusHandlers.length = 0;
  });

  afterEach(() => {
    cleanup();
  });

  it("shows starter buttons when no search folder is registered", async () => {
    mockChat([]);
    render(<Chat />);
    expect(
      await screen.findByText(
        "まずは話しかけてみてください。初期設定や使い方も、このままチャットで一緒に進められます。",
      ),
    ).toBeTruthy();
    expect(screen.getByRole("button", { name: "初期設定を一緒に進める" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "できることを聞く" })).toBeTruthy();
    expect(
      screen.queryByText("パソコン内の資料を検索しながら会話できます。ファイルの添付や、設定・使い方の相談もできます。"),
    ).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "初期設定を一緒に進める" }));
    await screen.findByText("案内します。");
    expect(mockInvoke).toHaveBeenCalledWith(
      "llm_send",
      expect.objectContaining({ content: "初期設定を一緒に進める" }),
    );
  });

  it("hides starter buttons when a search folder is already registered", async () => {
    mockChat([{ id: 1, path: "C:\\cases" }]);
    render(<Chat />);
    expect(await screen.findByRole("button", { name: "ファイル添付" })).toBeTruthy();
    expect(
      screen.queryByText(
        "パソコン内の資料を検索しながら会話できます。ファイルの添付や、設定・使い方の相談もできます。",
      ),
    ).toBeNull();
    expect(screen.queryByRole("button", { name: "初期設定を一緒に進める" })).toBeNull();
    expect(screen.queryByRole("button", { name: "できることを聞く" })).toBeNull();
    expect(
      screen.queryByText(
        "まずは話しかけてみてください。初期設定や使い方も、このままチャットで一緒に進められます。",
      ),
    ).toBeNull();
    expect(screen.queryByRole("button", { name: "ウェブ検索オフ" })).toBeNull();
    expect(await screen.findByRole("button", { name: "設定でモデルを指定" })).toBeTruthy();
  });

  it("shows recent notes and unread routine results on an empty chat", async () => {
    mockChat([{ id: 1, path: "C:\\cases" }], "local-model");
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
        case "llm_active_model":
          return "local-model";
        case "llm_list_threads":
          return [];
        case "llm_get_active_thread":
          return null;
        case "llm_list_messages":
        case "llm_list_sources":
          return [];
        case "llm_context_meter":
          return 10;
        case "consume_chat_shortcut_focus":
          return false;
        case "list_folders":
          return [{ id: 1, path: "C:\\cases" }];
        case "list_notes":
          return [
            { id: "n-old", title: "古いノート", updatedAt: 1 },
            { id: "n-new", title: "新しいノート", updatedAt: 9 },
          ];
        case "routine_pending_runs":
          return [
            {
              id: "run-1",
              routineId: "rt-1",
              routineName: "朝の確認",
              startedAt: 3,
              pending: true,
            },
          ];
        default:
          return null;
      }
    });
    render(<Chat />);
    expect(await screen.findByRole("button", { name: "新しいノート" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "古いノート" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "朝の確認" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "設定でモデルを指定" })).toBeNull();
    expect(screen.queryByText("パソコン内の資料を検索しながら会話できます。ファイルの添付や、設定・使い方の相談もできます。")).toBeNull();
  });

  it("shows the bound note title after choosing a recent note", async () => {
    let active: Record<string, unknown> | null = null;
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; noteId?: string }) => {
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
          return active ? [active] : [];
        case "llm_get_active_thread":
          return active;
        case "llm_list_messages":
        case "llm_list_sources":
        case "routine_pending_runs":
          return [];
        case "llm_context_meter":
          return 10;
        case "consume_chat_shortcut_focus":
          return false;
        case "list_folders":
          return [{ id: 1, path: "C:\\cases" }];
        case "list_notes":
          return [{ id: "n-new", title: "新しいノート", updatedAt: 9 }];
        case "llm_create_thread":
          active = { ...created, noteId: "" };
          return active;
        case "llm_set_thread_note":
          active = { ...(active ?? created), id: args?.id ?? created.id, noteId: args?.noteId ?? "" };
          return active;
        default:
          return null;
      }
    });
    render(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: "新しいノート" }));
    expect(await screen.findByRole("button", { name: "ノート: 新しいノート" })).toBeTruthy();
    expect(screen.queryByText("ノート: （削除済み）")).toBeNull();
  });

  it("refreshes unread routines when the chat window is focused again", async () => {
    let pending = [
      {
        id: "run-1",
        routineId: "rt-1",
        routineName: "朝の確認",
        startedAt: 3,
        pending: true,
      },
    ];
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
          return [];
        case "llm_get_active_thread":
          return null;
        case "llm_list_messages":
        case "llm_list_sources":
        case "list_notes":
          return [];
        case "llm_context_meter":
          return 10;
        case "consume_chat_shortcut_focus":
          return false;
        case "list_folders":
          return [{ id: 1, path: "C:\\cases" }];
        case "routine_pending_runs":
          return pending;
        default:
          return null;
      }
    });
    render(<Chat />);
    expect(await screen.findByRole("button", { name: "朝の確認" })).toBeTruthy();
    pending = [];
    listeners.get("routines-updated")?.({ payload: null });
    await vi.waitFor(() => {
      expect(screen.queryByRole("button", { name: "朝の確認" })).toBeNull();
    });
  });

  it("puts the model switcher right after the prompt button", async () => {
    const name = "example-org/very-long-model-name-instruct-32b-q4_k_m";
    mockChat([], name);
    render(<Chat />);
    const trigger = await screen.findByRole("button", { name: `モデルの切り替え（使用中: ${name}）` });
    expect(trigger.title).toBe(name);
    const prompt = screen.getByRole("button", { name: "プロンプトの保存と呼出" });
    expect(prompt.parentElement?.nextElementSibling).toBe(trigger.parentElement);

    cleanup();
    mockChat([]);
    render(<Chat />);
    expect(
      await screen.findByRole("button", { name: "モデルの切り替え（使用中: 未設定）" }),
    ).toBeTruthy();
  });
});
