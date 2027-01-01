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
  searchEnabled: true,
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

function mockChat(searxngUrl: string, searchEnabled = true) {
  mockInvoke.mockImplementation(async (cmd: string, args?: { searchEnabled?: boolean }) => {
    switch (cmd) {
      case "is_app_ready":
        return true;
      case "get_settings":
        return {
          fontSize: 14,
          llmMaxContextTokens: 131_072,
          searxngUrl,
          searchMode: "local",
        };
      case "llm_thinking_budget":
        return { state: "unset" };
      case "llm_active_model":
        return "local-model";
      case "llm_list_threads":
        return [{ ...thread, searchEnabled }];
      case "llm_get_active_thread":
        return { ...thread, searchEnabled };
      case "llm_list_messages":
        return [
          {
            id: "m1",
            threadId: thread.id,
            role: "user",
            content: "質問",
            createdAt: 2,
          },
        ];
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
      case "llm_set_thread_search":
        return { ...thread, searchEnabled: Boolean(args?.searchEnabled) };
      default:
        return null;
    }
  });
}

describe("chat toolbar", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it("moves conversation controls to the top bar and hides web search without SearXNG", async () => {
    mockChat("");
    render(<Chat />);
    expect(await screen.findByText("質問")).toBeTruthy();
    expect(screen.getByRole("button", { name: "契約の相談" }).getAttribute("title")).toBe(
      "ダブルクリックで名前変更",
    );
    const bar = document.querySelector(".chat-main-bar");
    expect(bar?.textContent).toContain("契約の相談");
    expect(bar?.textContent).toContain("検索範囲");
    expect(bar?.textContent).toContain("対象ノート");
    expect(bar?.textContent).not.toContain("会話一覧");
    const sidebarToggle = screen.getByRole("button", { name: "会話一覧を隠す" });
    expect(sidebarToggle.getAttribute("aria-expanded")).toBe("true");
    expect(sidebarToggle.getAttribute("title")).toBe("会話一覧を隠す");
    expect(sidebarToggle.querySelector("svg")).toBeTruthy();
    fireEvent.click(sidebarToggle);
    expect(screen.getByRole("button", { name: "会話一覧を表示" }).getAttribute("aria-expanded")).toBe(
      "false",
    );
    expect(screen.getByRole("button", { name: "会話一覧を表示" }).getAttribute("title")).toBe(
      "会話一覧を表示",
    );
    fireEvent.click(screen.getByRole("button", { name: "会話一覧を表示" }));
    expect(screen.getByRole("button", { name: "会話一覧を隠す" }).getAttribute("aria-expanded")).toBe(
      "true",
    );
    expect(screen.queryByRole("button", { name: "ウェブ検索オフ" })).toBeNull();
    expect(screen.getByRole("button", { name: "インデックス検索オン" })).toBeTruthy();
    expect(screen.getByRole("button", { name: /コンテキストの目安/ })).toBeTruthy();
    expect(screen.queryByText("思考の上限は未設定")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /コンテキストの目安/ }));
    expect(screen.getByText("思考の上限は未設定")).toBeTruthy();
    const meter = screen.getByRole("button", { name: /コンテキストの目安/ }).textContent ?? "";
    const detail = document.querySelector(".chat-context-detail");
    expect(detail?.textContent).toContain("思考の上限は未設定");
    expect(detail?.textContent).not.toContain(meter);
  });

  it("shows web search when SearXNG is configured and dims scope when index search is off", async () => {
    mockChat("http://127.0.0.1:8080", false);
    render(<Chat />);
    const web = await screen.findByRole("button", { name: /ウェブ検索オフ/ });
    expect(web.getAttribute("title")).toContain("検索語のみ外部に送信されます");
    expect(document.querySelector(".chat-main-scope")?.classList.contains("is-inactive")).toBe(
      true,
    );
  });
});
