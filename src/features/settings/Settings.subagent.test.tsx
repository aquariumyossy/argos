import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
  llmEndpoints: [
    { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local", priority: false },
    { url: "http://127.0.0.1:11435/v1", apiKey: "", model: "fast", priority: false },
  ],
  llmAutoSwitch: false,
  llmSubagentEndpoint: -1,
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

function mockSettings(initial = baseSettings) {
  mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof baseSettings }) => {
    if (cmd === "get_settings") return { ...initial, calendarIcalFeeds: [] };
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
}

describe("subagent endpoint setting", () => {
  afterEach(() => {
    cleanup();
    mockInvoke.mockReset();
  });

  it("defaults to unused and saves the chosen registered endpoint", async () => {
    mockSettings();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));

    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe("");

    fireEvent.change(select, { target: { value: "1" } });
    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));

    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
      expect(saves.length).toBeGreaterThan(0);
    });
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const saved = saves[saves.length - 1]?.[1] as {
      settings: { llmSubagentEndpoint: number };
    };
    expect(saved.settings.llmSubagentEndpoint).toBe(1);
  });

  it("clears the selection when the chosen endpoint is removed", async () => {
    mockSettings({ ...baseSettings, llmSubagentEndpoint: 1 });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));

    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe("1");

    fireEvent.click(screen.getAllByRole("button", { name: "削除" })[1]);
    expect(
      (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
        .value,
    ).toBe("");
  });

  it("clears the selection as soon as the chosen endpoint URL is emptied", async () => {
    mockSettings({ ...baseSettings, llmSubagentEndpoint: 1 });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));

    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe("1");

    fireEvent.change(screen.getByRole("textbox", { name: "接続先 2 のベース URL" }), {
      target: { value: "" },
    });
    expect(
      (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
        .value,
    ).toBe("");
  });

  it("treats a missing saved endpoint as unused", async () => {
    mockSettings({ ...baseSettings, llmSubagentEndpoint: 4 });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe("");
  });
});
