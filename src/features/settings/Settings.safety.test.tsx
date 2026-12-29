import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Settings from "./Settings";
import { answerConfirm } from "../../components/confirmDialogTestHelpers";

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
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

const settings = {
  shortcut: "Ctrl+Alt+A",
  notesShortcut: "Ctrl+Alt+N",
  maxResults: 10,
  fontSize: 16,
  indexIntervalSecs: 3600,
  popupWidth: 600,
  popupHeight: 800,
  popupPosition: "right",
  remoteServerPort: 17890,
  searchMode: "remote",
  remoteUrl: "http://host-pc:17890",
  remoteToken: "token-1",
  remoteTimeoutMs: 3000,
  calendarIcalFeeds: [],
  llmEndpoints: [],
  searxngUrl: "http://127.0.0.1:8080",
  searxngTimeoutMs: 8000,
  ocrEngine: "windows",
};

const folder = {
  id: 7,
  path: "C:\\案件\\資料",
  publicPath: "",
  enabled: true,
  indexedCount: 12,
};

let testConnection: (command: string) => Promise<string>;

beforeEach(() => {
  testConnection = async () => "接続できました";
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (command: string) => {
    switch (command) {
      case "is_app_ready":
        return true;
      case "get_settings":
        return { ...settings };
      case "list_folders":
        return [folder];
      case "list_search_words":
        return [{ id: 1, word: "売掛金" }];
      case "list_exclude_paths":
      case "mail_list_folders":
        return [];
      case "test_searxng_connection":
      case "test_remote_connection":
        return testConnection(command);
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

function invoked(command: string) {
  return mockInvoke.mock.calls.filter((call) => call[0] === command);
}

async function openTab(name: string) {
  render(<Settings />);
  fireEvent.click(await screen.findByRole("button", { name }));
}

const deletions = [
  {
    name: "registered folder removal",
    tab: "フォルダ設定",
    command: "remove_folder",
    named: [folder.path, "OCR 結果", "インデックスの作り直し"],
    async ask() {
      fireEvent.click(await screen.findByRole("button", { name: "その他の操作" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "削除" }));
    },
  },
  {
    name: "search word removal",
    tab: "辞書登録",
    command: "clear_search_words",
    named: ["検索ワード 1 件"],
    async ask() {
      fireEvent.click(await screen.findByRole("button", { name: "すべて削除" }));
    },
  },
  {
    name: "search history removal",
    tab: "辞書登録",
    command: "clear_search_term_history",
    named: ["検索履歴"],
    async ask() {
      fireEvent.click(await screen.findByRole("button", { name: "検索履歴をクリア" }));
    },
  },
];

describe.each(deletions)("$name", ({ tab, command, named, ask }) => {
  async function askToDelete() {
    await openTab(tab);
    await ask();
    return screen.getByRole("alertdialog");
  }

  it("explains what is deleted before anything runs", async () => {
    const dialog = await askToDelete();
    for (const text of named) expect(dialog.textContent).toContain(text);
    expect(dialog.textContent).toContain("原本ファイルは変わりません。");
    expect(invoked(command)).toHaveLength(0);
  });

  it.each(["キャンセル", "Escape"] as const)("does nothing on %s", async (answer) => {
    await askToDelete();
    await answerConfirm(answer);
    expect(invoked(command)).toHaveLength(0);
  });

  it("deletes on 削除", async () => {
    await askToDelete();
    await answerConfirm("削除");
    await waitFor(() => expect(invoked(command)).toHaveLength(1));
  });
});

const connections = [
  {
    tab: "ローカルLLM",
    button: "SearXNG 接続テスト",
    result: "SearXNG 接続テスト結果",
    command: "test_searxng_connection",
    input: "http://127.0.0.1:8080",
    args: { url: "http://127.0.0.1:9999" },
  },
  {
    tab: "インデックス共有",
    button: "接続テスト",
    result: "ホスト接続テスト結果",
    command: "test_remote_connection",
    input: "http://host-pc:17890",
    args: { url: "http://127.0.0.1:9999", token: "token-1", timeoutMs: 3000 },
  },
];

describe.each(connections)("$command", ({ tab, button, result, command, input, args }) => {
  async function editAndTest() {
    await openTab(tab);
    const field = await screen.findByDisplayValue(input);
    fireEvent.change(field, { target: { value: "http://127.0.0.1:9999" } });
    const testButton = screen.getByRole("button", { name: button });
    fireEvent.click(testButton);
    return { field, testButton };
  }

  it("tests the values on screen without saving any setting", async () => {
    await editAndTest();
    await screen.findByText("接続できました");
    expect(mockInvoke).toHaveBeenCalledWith(command, args);
    expect(invoked("update_settings")).toHaveLength(0);
  });

  it("shows progress and then success beside the button", async () => {
    let finish: (message: string) => void = () => {};
    testConnection = () => new Promise((resolve) => (finish = resolve));
    const { testButton } = await editAndTest();

    const running = screen.getByRole("status", { name: result });
    expect(running.textContent).toContain("テスト中");
    expect(running.parentElement).toBe(testButton.parentElement);

    finish("接続できました");
    const done = await screen.findByText("接続できました");
    const status = done.closest('[role="status"]') as HTMLElement;
    expect(within(status).getByText("成功")).toBeTruthy();
    expect(status.className).toContain("is-ok");
  });

  it("shows a failure as an alert that is not styled as success", async () => {
    testConnection = async () => Promise.reject("接続できません");
    const { testButton } = await editAndTest();

    const alert = await screen.findByRole("alert", { name: result });
    expect(within(alert).getByText("失敗")).toBeTruthy();
    expect(alert.textContent).toContain("接続できません");
    expect(alert.className).toContain("is-error");
    expect(alert.classList.contains("msg")).toBe(false);
    expect(alert.parentElement).toBe(testButton.parentElement);
  });

  it("drops the result once the input changes", async () => {
    const { field } = await editAndTest();
    await screen.findByText("接続できました");
    fireEvent.change(field, { target: { value: "http://127.0.0.1:1" } });
    expect(screen.queryByText("接続できました")).toBeNull();
  });
});
