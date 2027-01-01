import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import Settings from "./Settings";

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
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

const settings = {
  shortcut: "Ctrl+Alt+A",
  notesShortcut: "Ctrl+Alt+N",
  maxResults: 10,
  fontSize: 14,
  indexIntervalSecs: 3600,
  autostart: false,
  popupWidth: 640,
  popupHeight: 520,
  popupPosition: "center",
  remoteServerEnabled: false,
  remoteServerPort: 17890,
  remoteServerToken: "",
  searchMode: "local",
  remoteUrl: "",
  remoteToken: "",
  remoteTimeoutMs: 3000,
  posFilterEnabled: true,
  mailEnabled: false,
  mailDaysBack: 730,
  mailSyncIntervalSecs: 3600,
  mailLatestOnly: false,
  mailIndexAttachments: false,
  mailThreadCollapse: true,
  mailLastSyncAt: "",
  chatworkEnabled: false,
  chatworkSyncIntervalMins: 60,
  chatworkIndexAttachments: false,
  chatworkLastSyncAt: "",
  calendarEnabled: false,
  calendarDaysBack: 7,
  calendarDaysAhead: 60,
  calendarSyncIntervalSecs: 3600,
  calendarLastSyncAt: "",
  calendarTruncated: false,
  calendarIcalFeeds: [],
  llmBaseUrl: "http://127.0.0.1:11434/v1",
  llmApiKey: "",
  llmModel: "local",
  llmEndpoints: [{ url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local", priority: false }],
  llmAutoSwitch: false,
  llmSubagentEndpoint: -1,
  llmSubagentModel: "",
  llmTimeoutMs: 120000,
  llmMaxContextTokens: 131072,
  llmContextFromServer: false,
  llmSystemPrompt: "",
  llmThinking: "on",
  llmMaxToolRounds: 8,
  llmSearchTopK: 4,
  searxngUrl: "",
  searxngTimeoutMs: 8000,
  llmWebSearchTopK: 5,
  officeRevisionAuthor: "",
  officeSelfCheck: true,
  ocrEngine: "windows",
  ocrPaused: false,
};

afterEach(() => {
  cleanup();
  mockInvoke.mockReset();
  listeners.clear();
});

function install() {
  mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof settings }) => {
    if (cmd === "get_settings") return settings;
    if (cmd === "update_settings") return args?.settings ?? settings;
    if (cmd === "windows_user_name") return "利用者";
    if (
      cmd === "list_folders" ||
      cmd === "list_exclude_paths" ||
      cmd === "list_search_words" ||
      cmd === "mail_list_folders" ||
      cmd === "calendar_list_folders" ||
      cmd === "chatwork_list_rooms"
    ) {
      return [];
    }
    if (
      cmd === "mail_indexed_count" ||
      cmd === "calendar_event_count" ||
      cmd === "chatwork_indexed_count"
    ) {
      return 0;
    }
    if (cmd === "chatwork_has_token") return false;
    if (cmd === "get_lan_ip_hint") return null;
    if (cmd === "ocr_status") {
      return { current: 0, total: 0, paused: false };
    }
    return null;
  });
}

describe("settings grouping", () => {
  it("shows three quiet headings and keeps every tab", async () => {
    install();
    render(<Settings />);
    await screen.findByRole("region", { name: "操作方法" });
    const nav = screen.getByRole("navigation", { name: "設定グループ" });
    expect([...nav.querySelectorAll(".settings-nav-group-title")].map((node) => node.textContent)).toEqual([
      "基本",
      "連携・共有",
      "管理",
    ]);
    expect(nav.querySelector("details")).toBeNull();
    for (const name of [
      "操作方法",
      "フォルダ設定",
      "ローカルLLM",
      "各種設定",
      "メール設定",
      "Chatwork",
      "予定表",
      "インデックス共有",
      "辞書登録",
      "クレジット",
    ]) {
      expect(screen.getByRole("button", { name })).toBeTruthy();
    }
  });

  it("opens a grouped tab from a deep link", async () => {
    install();
    render(<Settings />);
    await screen.findByRole("region", { name: "操作方法" });
    listeners.get("settings-open-tab")?.({ payload: "llm" });
    await waitFor(() => {
      expect(screen.getByRole("region", { name: "ローカルLLM" })).toBeTruthy();
    });
  });

  it("splits the local LLM tab into three always-open sections", async () => {
    install();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const panel = await screen.findByRole("region", { name: "ローカルLLM" });
    expect(
      [...panel.querySelectorAll(".settings-card > h2 .settings-heading-text")].map(
        (node) => node.textContent,
      ),
    ).toEqual(["接続", "モデル", "動作"]);
    expect(panel.querySelector("details")).toBeNull();
    expect(screen.getByRole("textbox", { name: "接続先 1 のベース URL" })).toBeTruthy();
    expect(screen.getByRole("combobox", { name: "サブエージェントの接続先" })).toBeTruthy();
    expect(screen.getByRole("textbox", { name: "SearXNG URL" })).toBeTruthy();
  });

  it("splits the folder tab into three always-open sections", async () => {
    install();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "フォルダ設定" }));
    const panel = await screen.findByRole("region", { name: "フォルダ設定" });
    const titles = [...panel.querySelectorAll(".settings-card > h2 .settings-heading-text")].map(
      (node) => node.textContent,
    );
    expect(titles).toEqual(["検索対象フォルダ", "除外フォルダ", "インデックスと読み取り"]);
    expect(panel.querySelector("details")).toBeNull();
    expect(panel.textContent).toContain("登録フォルダ");
    expect(panel.textContent).toContain("スキャン文書の読み取り");
  });

  it("shows unsaved after an options edit and saves with Ctrl+S", async () => {
    install();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "各種設定" }));
    await screen.findByRole("region", { name: "各種設定" });
    fireEvent.click(screen.getByLabelText("Windows ログオン時に自動起動"));
    expect(screen.getByText("未保存")).toBeTruthy();
    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("update_settings", expect.anything());
    });
  });

  it("does not save on Ctrl+S while the IME is composing", async () => {
    install();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "各種設定" }));
    await screen.findByRole("region", { name: "各種設定" });
    fireEvent.keyDown(window, { key: "s", ctrlKey: true, isComposing: true, keyCode: 229 });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "update_settings")).toBe(false);
  });
});
