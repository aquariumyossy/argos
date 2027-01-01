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
  mailThreadCollapse: true,
  mailLastSyncAt: "",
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
  llmEndpoints: [{ url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local" }],
  llmAutoSwitch: false,
  llmTimeoutMs: 120000,
  llmMaxContextTokens: 131072,
  llmContextFromServer: false,
  llmSystemPrompt: "独自のシステムプロンプトです。",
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
  mockInvoke.mockImplementation(async (cmd: string) => {
    if (cmd === "get_settings") return settings;
    if (cmd === "windows_user_name") return "利用者";
    if (
      cmd === "list_folders" ||
      cmd === "list_exclude_paths" ||
      cmd === "list_search_words" ||
      cmd === "mail_list_folders" ||
      cmd === "calendar_list_folders"
    ) {
      return [];
    }
    if (cmd === "mail_indexed_count" || cmd === "calendar_event_count") return 0;
    if (cmd === "get_lan_ip_hint") return null;
    if (cmd === "ocr_status") {
      return { current: 0, total: 0, paused: false };
    }
    return null;
  });
}

describe("settings findability", () => {
  it("lists the chat shortcut next to the other shortcuts", async () => {
    install();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "各種設定" }));
    const panel = await screen.findByRole("region", { name: "各種設定" });
    expect(panel.textContent).toContain("チャットを開く");
    expect(panel.textContent).toContain("Ctrl + Alt + C");
    expect(panel.textContent).toContain("新しいノート");
    expect(panel.textContent).toContain("Ctrl + N");
    expect(panel.textContent).toContain("検索・絞り込み");
    expect(panel.textContent).toContain("Ctrl + F");
    expect(panel.textContent).toContain("Ctrl + S");
    expect(panel.textContent).toContain("F2");
    expect(panel.querySelector("details")).toBeNull();
  });

  it("opens the folder tab when asked from OCR progress", async () => {
    install();
    render(<Settings />);
    await screen.findByRole("region", { name: "操作方法" });
    listeners.get("settings-open-tab")?.({ payload: "folders" });
    await waitFor(() => {
      expect(screen.getByRole("region", { name: "フォルダ設定" })).toBeTruthy();
    });
  });
});
