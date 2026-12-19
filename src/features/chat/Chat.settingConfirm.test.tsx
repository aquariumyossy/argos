import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
  id: "thread-1",
  title: "会話",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 1,
};

describe("setting confirm button", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  afterEach(() => {
    cleanup();
  });

  it("disables 変更する while the confirmation is in progress", async () => {
    let release: (() => void) | undefined;
    const pending = new Promise<void>((resolve) => {
      release = resolve;
    });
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
          return [
            {
              id: "m1",
              threadId: thread.id,
              role: "assistant",
              kind: "notice",
              content: "予定表をオンにします。\n[[argos-setting]]\tabc-123",
              createdAt: 2,
            },
          ];
        case "llm_list_sources":
        case "list_notes":
        case "list_folders":
          return [];
        case "llm_context_meter":
          return 10;
        case "consume_chat_shortcut_focus":
          return false;
        case "confirm_chat_setting":
          await pending;
          return null;
        default:
          return null;
      }
    });

    render(<Chat />);
    const button = await screen.findByRole("button", { name: "変更する" });
    fireEvent.click(button);
    fireEvent.click(button);
    await waitFor(() => {
      expect((screen.getByRole("button", { name: "変更する" }) as HTMLButtonElement).disabled).toBe(
        true,
      );
    });
    expect(
      mockInvoke.mock.calls.filter((call) => call[0] === "confirm_chat_setting"),
    ).toHaveLength(1);
    release?.();
    await waitFor(() => {
      expect((screen.getByRole("button", { name: "変更する" }) as HTMLButtonElement).disabled).toBe(
        false,
      );
    });
  });
});
