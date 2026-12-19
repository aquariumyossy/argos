import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import Settings from "./Settings";

type Handler = () => void;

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
  popupPosition: "center" as const,
  remoteServerEnabled: false,
  remoteServerPort: 17890,
  remoteServerToken: "",
  searchMode: "local" as const,
  remoteUrl: "",
  remoteToken: "",
  remoteTimeoutMs: 3000,
  posFilterEnabled: true,
  mailEnabled: true,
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
  calendarIcalFeeds: [] as [],
  llmBaseUrl: "http://127.0.0.1:11434/v1",
  llmApiKey: "",
  llmModel: "local",
  llmEndpoints: [{ url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local", priority: false }],
  llmAutoSwitch: false,
  llmTimeoutMs: 120000,
  llmMaxContextTokens: 131072,
  llmSystemPrompt: "独自のシステムプロンプトです。",
  llmThinking: "on" as const,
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

describe("settings chat sync", () => {
  afterEach(() => {
    cleanup();
    mockInvoke.mockReset();
    listeners.clear();
  });

  it("reloads mail folders and OCR engine after a chat settings update", async () => {
    let mailSelected = false;
    let ocrEngine = "windows";
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return { ...settings, ocrEngine, calendarIcalFeeds: [] };
      if (cmd === "list_folders" || cmd === "list_exclude_paths" || cmd === "list_search_words") {
        return [];
      }
      if (cmd === "mail_list_folders") {
        return [
          {
            id: 1,
            storeId: "store",
            entryId: "inbox",
            name: "受信トレイ",
            pathLabel: "受信トレイ",
            selected: mailSelected,
            itemCount: 1,
            indexedCount: 0,
          },
        ];
      }
      if (cmd === "calendar_list_folders") return [];
      if (cmd === "mail_indexed_count" || cmd === "calendar_event_count") return 0;
      if (cmd === "get_lan_ip_hint") return null;
      if (cmd === "update_settings") return { ...settings, ocrEngine, calendarIcalFeeds: [] };
      if (cmd === "ocr_status") {
        return {
          engine: ocrEngine,
          paused: false,
          current: 0,
          total: 0,
          japaneseOcrReady: true,
          japaneseOcrMessage: "",
          runtimeReady: true,
          runtimeMessage: "",
          runtimeVersion: "",
          runtimePath: "",
          smallReady: ocrEngine === "ppocr-small",
          mediumReady: false,
          downloadRunning: false,
          downloadMessage: "",
          modelDir: "",
          holdMessage: "",
        };
      }
      return null;
    });

    render(<Settings />);
    await screen.findByRole("button", { name: "ローカルLLM" });
    mailSelected = true;
    ocrEngine = "ppocr-small";
    listeners.get("settings-updated")?.();
    await waitFor(() => {
      expect(
        mockInvoke.mock.calls.filter((call) => call[0] === "mail_list_folders").length,
      ).toBeGreaterThan(0);
    });
    screen.getByRole("button", { name: "ローカルLLM" }).click();
    const save = await screen.findByRole("button", { name: "設定を保存" });
    save.click();
    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
      const saved = saves[saves.length - 1]?.[1] as { settings?: { ocrEngine?: string } };
      expect(saved?.settings?.ocrEngine).toBe("ppocr-small");
    });
  });

  it("refreshes sync timestamps after a chat sync and keeps them on save", async () => {
    let mailLastSyncAt = "";
    let calendarLastSyncAt = "";
    let calendarTruncated = false;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") {
        return {
          ...settings,
          mailLastSyncAt,
          calendarLastSyncAt,
          calendarTruncated,
          calendarIcalFeeds: [],
        };
      }
      if (cmd === "list_folders" || cmd === "list_exclude_paths" || cmd === "list_search_words") {
        return [];
      }
      if (cmd === "mail_list_folders" || cmd === "calendar_list_folders") return [];
      if (cmd === "mail_indexed_count" || cmd === "calendar_event_count") return 0;
      if (cmd === "get_lan_ip_hint") return null;
      if (cmd === "update_settings") {
        return {
          ...settings,
          mailLastSyncAt,
          calendarLastSyncAt,
          calendarTruncated,
          calendarIcalFeeds: [],
        };
      }
      if (cmd === "ocr_status") {
        return {
          engine: "windows",
          paused: false,
          current: 0,
          total: 0,
          japaneseOcrReady: true,
          japaneseOcrMessage: "",
          runtimeReady: true,
          runtimeMessage: "",
          runtimeVersion: "",
          runtimePath: "",
          smallReady: false,
          mediumReady: false,
          downloadRunning: false,
          downloadMessage: "",
          modelDir: "",
          holdMessage: "",
        };
      }
      return null;
    });

    render(<Settings />);
    await screen.findByRole("button", { name: "メール設定" });
    mailLastSyncAt = "2026-12-03T00:00:00Z";
    calendarLastSyncAt = "2026-12-04T00:00:00Z";
    calendarTruncated = true;
    listeners.get("settings-updated")?.();
    screen.getByRole("button", { name: "メール設定" }).click();
    await screen.findByText(/最終同期: 2026-12-03T00:00:00Z/);
    screen.getByRole("button", { name: "予定表" }).click();
    await screen.findByText(/2026-12-04T00:00:00Z/);
    await screen.findByText(/件数上限で打ち切り/);
    screen.getByRole("button", { name: "ローカルLLM" }).click();
    await waitFor(() => {
      expect(mockInvoke.mock.calls.some((call) => call[0] === "llm_list_models")).toBe(true);
    });
    const save = await screen.findByRole("button", { name: "設定を保存" });
    save.click();
    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
      const saved = saves[saves.length - 1]?.[1] as {
        settings?: {
          mailLastSyncAt?: string;
          calendarLastSyncAt?: string;
          calendarTruncated?: boolean;
        };
      };
      expect(saved?.settings?.mailLastSyncAt).toBe("2026-12-03T00:00:00Z");
      expect(saved?.settings?.calendarLastSyncAt).toBe("2026-12-04T00:00:00Z");
      expect(saved?.settings?.calendarTruncated).toBe(true);
    });
  });
});
