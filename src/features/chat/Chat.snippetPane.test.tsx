import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";
import { OPEN_IN_PANE_LABEL } from "./chatBlockPane";
import { PREVIEW_PANE_WIDTH_KEY } from "./chatPreviewPane";

const thread = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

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

const answer = `比較です。

| 項目 | 内容 |
| --- | --- |
| 甲 | 乙 |

\`\`\`ts
print(1)
\`\`\`
`;

beforeEach(() => {
  localStorage.clear();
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
        return [
          {
            id: "u",
            threadId: thread.id,
            role: "user",
            content: "比較して",
            createdAt: 1,
          },
          {
            id: "a",
            threadId: thread.id,
            role: "assistant",
            content: answer,
            createdAt: 2,
          },
        ];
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
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

function pane(): HTMLElement | null {
  const node = document.querySelector("[data-chat-preview-pane]");
  return node instanceof HTMLElement ? node : null;
}

describe("chat snippet pane", () => {
  it("opens a table in the right pane from the frame button and keeps copy working", async () => {
    render(<Chat />);
    await screen.findByRole("table");
    expect(screen.getByRole("button", { name: "ここまでの会話を要約してノートへ" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "ノートに保存" })).toBeNull();

    fireEvent.click(screen.getByRole("cell", { name: "甲" }));
    expect(pane()).toBeNull();

    const openButtons = screen.getAllByRole("button", { name: OPEN_IN_PANE_LABEL });
    fireEvent.click(openButtons[0]!);
    const tablePane = pane();
    expect(tablePane).toBeTruthy();
    expect(tablePane?.querySelector(".chat-preview-title")?.textContent).toBe("表");
    expect(tablePane?.querySelector(".chat-preview-open")).toBeNull();
    expect(tablePane?.textContent).toContain("甲");
    expect(tablePane?.querySelector("table")).toBeTruthy();

    fireEvent.click(tablePane!.querySelector(".chat-preview-close")!);
    expect(pane()).toBeNull();

    fireEvent.click(screen.getAllByRole("button", { name: OPEN_IN_PANE_LABEL })[1]!);
    const codePane = pane();
    expect(codePane?.querySelector(".chat-preview-title")?.textContent).toBe("tsのコード");
    expect(codePane?.textContent).toContain("print(1)");

    fireEvent.click(screen.getByRole("button", { name: "tsのコードをコピー" }));
  });

  it("keeps the remembered pane width when the pane is closed or the window is narrow", async () => {
    localStorage.setItem(PREVIEW_PANE_WIDTH_KEY, "700");
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1100 });
    const proto = HTMLElement.prototype;
    const previous = Object.getOwnPropertyDescriptor(proto, "clientWidth");
    Object.defineProperty(proto, "clientWidth", {
      configurable: true,
      get() {
        if (this instanceof HTMLElement && this.classList.contains("chat")) return 1100;
        return previous?.get ? previous.get.call(this) : 0;
      },
    });
    try {
      render(<Chat />);
      await screen.findByRole("table");
      expect(localStorage.getItem(PREVIEW_PANE_WIDTH_KEY)).toBe("700");

      fireEvent.click(screen.getAllByRole("button", { name: OPEN_IN_PANE_LABEL })[0]!);
      const splitter = screen.getByRole("separator", { name: "プレビューの幅を変更" });
      expect(Number(splitter.getAttribute("aria-valuenow"))).toBe(590);
      expect(localStorage.getItem(PREVIEW_PANE_WIDTH_KEY)).toBe("700");

      fireEvent.click(pane()!.querySelector(".chat-preview-close")!);
      expect(pane()).toBeNull();
      expect(localStorage.getItem(PREVIEW_PANE_WIDTH_KEY)).toBe("700");

      fireEvent.click(screen.getAllByRole("button", { name: OPEN_IN_PANE_LABEL })[0]!);
      expect(
        Number(screen.getByRole("separator", { name: "プレビューの幅を変更" }).getAttribute("aria-valuenow")),
      ).toBe(590);
      expect(localStorage.getItem(PREVIEW_PANE_WIDTH_KEY)).toBe("700");
    } finally {
      if (previous) Object.defineProperty(proto, "clientWidth", previous);
      else delete (proto as { clientWidth?: number }).clientWidth;
    }
  });

  it("lets a stored pane width stay above the old 720px cap until the window clamps it", async () => {
    localStorage.setItem(PREVIEW_PANE_WIDTH_KEY, "900");
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1600 });
    render(<Chat />);
    await screen.findByRole("table");
    fireEvent.click(screen.getAllByRole("button", { name: OPEN_IN_PANE_LABEL })[0]!);
    const splitter = screen.getByRole("separator", { name: "プレビューの幅を変更" });
    expect(Number(splitter.getAttribute("aria-valuenow"))).toBeGreaterThan(720);
  });
});
