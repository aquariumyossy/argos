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
    expect(
      await screen.findByText(
        "パソコン内の資料を検索しながら会話できます。ファイルの添付や、設定・使い方の相談もできます。",
      ),
    ).toBeTruthy();
    expect(screen.queryByRole("button", { name: "初期設定を一緒に進める" })).toBeNull();
    expect(screen.queryByRole("button", { name: "できることを聞く" })).toBeNull();
    expect(
      screen.queryByText(
        "まずは話しかけてみてください。初期設定や使い方も、このままチャットで一緒に進められます。",
      ),
    ).toBeNull();
  });

  it("shows the model in use beside the input and nothing when none is set", async () => {
    const name = "example-org/very-long-model-name-instruct-32b-q4_k_m";
    mockChat([], name);
    render(<Chat />);
    const label = await screen.findByTitle(name);
    expect(label.textContent).toBe(name);
    expect(label.getAttribute("aria-label")).toBe(`使用中のモデル: ${name}`);

    cleanup();
    mockChat([]);
    render(<Chat />);
    await screen.findByRole("button", { name: "できることを聞く" });
    expect(screen.queryByLabelText(/使用中のモデル/)).toBeNull();
  });
});
