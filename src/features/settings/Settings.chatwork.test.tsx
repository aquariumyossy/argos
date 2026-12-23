import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import Settings from "./Settings";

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

const baseSettings = {
  shortcut: "Ctrl+Alt+A",
  notesShortcut: "Ctrl+Alt+N",
  maxResults: 10,
  fontSize: 16,
  indexIntervalSecs: 3600,
  autostart: false,
  popupWidth: 600,
  popupHeight: 800,
  popupPosition: "right" as const,
  remoteServerEnabled: false,
  remoteServerPort: 17890,
  remoteServerToken: "",
  searchMode: "local" as const,
  remoteUrl: "",
  remoteToken: "",
  remoteTimeoutMs: 3000,
  posFilterEnabled: true,
  mailEnabled: false,
  mailDaysBack: 100,
  mailSyncIntervalSecs: 3600,
  mailLatestOnly: false,
  mailIndexAttachments: true,
  mailThreadCollapse: true,
  mailLastSyncAt: "",
  chatworkEnabled: false,
  chatworkSyncIntervalMins: 60,
  chatworkIndexAttachments: true,
  chatworkLastSyncAt: "",
  calendarEnabled: false,
  calendarDaysBack: 7,
  calendarDaysAhead: 60,
  calendarSyncIntervalSecs: 3600,
  calendarLastSyncAt: "",
  calendarTruncated: false,
  calendarIcalFeeds: [] as [],
  llmBaseUrl: "http://127.0.0.1:11434/v1",
  llmApiKey: "",
  llmModel: "",
  llmEndpoints: [] as [],
  llmAutoSwitch: false,
  llmTimeoutMs: 120000,
  llmMaxContextTokens: 120000,
  llmSystemPrompt: "prompt",
  llmThinking: "on" as const,
  llmMaxToolRounds: 8,
  llmSearchTopK: 8,
  searxngUrl: "",
  searxngTimeoutMs: 8000,
  llmWebSearchTopK: 5,
  officeRevisionAuthor: "",
  officeSelfCheck: true,
  ocrEngine: "windows",
  ocrPaused: false,
};

function install() {
  mockInvoke.mockImplementation(async (cmd: string) => {
    if (cmd === "get_settings") return { ...baseSettings, calendarIcalFeeds: [] };
    if (cmd === "list_folders") return [];
    if (cmd === "list_exclude_paths") return [];
    if (cmd === "list_search_words") return [];
    if (cmd === "mail_list_folders") return [];
    if (cmd === "mail_indexed_count") return 0;
    if (cmd === "chatwork_has_token") return true;
    if (cmd === "chatwork_indexed_count") return 0;
    if (cmd === "chatwork_list_rooms") return [];
    if (cmd === "is_app_ready") return true;
    return null;
  });
}

async function openChatworkTab() {
  render(<Settings />);
  const tab = await screen.findByRole("button", { name: "Chatwork" });
  fireEvent.click(tab);
}

afterEach(() => {
  cleanup();
  mockInvoke.mockReset();
});

describe("Settings Chatwork tab", () => {
  it("shows connection test beside the test button", async () => {
    install();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "chatwork_test_connection") {
        return { accountName: "利用者A", organization: "", status: "接続できました" };
      }
      if (cmd === "get_settings") return { ...baseSettings, calendarIcalFeeds: [] };
      if (cmd === "list_folders") return [];
      if (cmd === "list_exclude_paths") return [];
      if (cmd === "list_search_words") return [];
      if (cmd === "mail_list_folders") return [];
      if (cmd === "mail_indexed_count") return 0;
      if (cmd === "chatwork_has_token") return true;
      if (cmd === "chatwork_indexed_count") return 0;
      if (cmd === "chatwork_list_rooms") return [];
      if (cmd === "is_app_ready") return true;
      return null;
    });
    await openChatworkTab();
    const testBtn = screen.getByRole("button", { name: "接続テスト" });
    fireEvent.click(testBtn);
    const status = await screen.findByRole("status");
    expect(status.textContent).toContain("接続できました");
  });

  it("renders sync interval and attachment toggle", async () => {
    install();
    await openChatworkTab();
    expect(screen.getByText("自動同期間隔（分・0 で手動のみ）")).toBeTruthy();
    expect(screen.getByLabelText("添付ファイルも読み込む")).toBeTruthy();
  });

  it("does not clear token when saving with an empty input", async () => {
    install();
    await openChatworkTab();
    fireEvent.click(screen.getByRole("button", { name: "トークンを保存" }));
    await act(async () => {
      await Promise.resolve();
    });
    const cleared = mockInvoke.mock.calls.some((c) => c[0] === "chatwork_clear_token");
    const set = mockInvoke.mock.calls.some((c) => c[0] === "chatwork_set_token");
    expect(cleared).toBe(false);
    expect(set).toBe(false);
  });
});