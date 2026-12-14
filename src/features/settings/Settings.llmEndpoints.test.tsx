import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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
  calendarIcalFeeds: [] as [],
  llmBaseUrl: "http://127.0.0.1:11434/v1",
  llmApiKey: "",
  llmModel: "local",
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

describe("local LLM endpoints", () => {
  afterEach(() => {
    cleanup();
    mockInvoke.mockReset();
  });

  it("keeps a single endpoint from the old fields and can add another", async () => {
    mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof baseSettings }) => {
      if (cmd === "get_settings") return { ...baseSettings, calendarIcalFeeds: [] };
      if (cmd === "update_settings") return { ...args?.settings, calendarIcalFeeds: [] };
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
      return null;
    });

    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));

    const first = (await screen.findByRole("textbox", {
      name: "接続先 1 のベース URL",
    })) as HTMLInputElement;
    expect(first.value).toBe("http://127.0.0.1:11434/v1");
    expect(
      (screen.getByRole("combobox", { name: "接続先 1 のモデル" }) as HTMLInputElement).value,
    ).toBe("local");

    const auto = screen.getByRole("combobox", {
      name: "接続先の自動切り替え",
    }) as HTMLSelectElement;
    expect(auto.value).toBe("off");
    fireEvent.change(auto, { target: { value: "on" } });

    fireEvent.click(screen.getByRole("button", { name: "接続先を追加" }));
    const second = (await screen.findByRole("textbox", {
      name: "接続先 2 のベース URL",
    })) as HTMLInputElement;
    fireEvent.change(second, { target: { value: "http://127.0.0.1:8080/v1" } });
    fireEvent.change(screen.getByRole("combobox", { name: "接続先 2 のモデル" }), {
      target: { value: "other" },
    });

    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const saved = saves[saves.length - 1]?.[1] as {
      settings: {
        llmAutoSwitch: boolean;
        llmBaseUrl: string;
        llmModel: string;
        llmEndpoints: { url: string; model: string }[];
      };
    };
    expect(saved.settings.llmAutoSwitch).toBe(true);
    expect(saved.settings.llmEndpoints).toEqual([
      { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local" },
      { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "other" },
    ]);
    expect(saved.settings.llmBaseUrl).toBe("http://127.0.0.1:11434/v1");
    expect(saved.settings.llmModel).toBe("local");
  });

  it("tests the row being edited even when a save would drop an empty row", async () => {
    mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof baseSettings & {
      llmEndpoints?: { url: string; apiKey: string; model: string }[];
      endpoint?: { url: string };
    }; endpoint?: { url: string } }) => {
      if (cmd === "get_settings") {
        return {
          ...baseSettings,
          calendarIcalFeeds: [],
          llmEndpoints: [
            { url: "", apiKey: "", model: "" },
            { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "other" },
          ],
          llmAutoSwitch: false,
        };
      }
      if (cmd === "update_settings") {
        const endpoints = (args?.settings?.llmEndpoints ?? []).filter((ep) => ep.url.trim());
        return { ...args?.settings, calendarIcalFeeds: [], llmEndpoints: endpoints };
      }
      if (cmd === "llm_test_connection") {
        return { message: "接続できました。", loopback: true, models: [] };
      }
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
      return null;
    });

    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    fireEvent.click(await screen.findByRole("button", { name: "接続先 2 の接続テスト" }));
    await screen.findByText("接続できました。");
    const calls = mockInvoke.mock.calls.filter((call) => call[0] === "llm_test_connection");
    expect(calls[0]?.[1]).toMatchObject({
      endpoint: { url: "http://127.0.0.1:8080/v1", model: "other" },
    });
  });
});
