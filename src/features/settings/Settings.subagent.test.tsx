import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
  llmSubagentModel: "",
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

function optionValue(index: number, model: string): string {
  return `${index}\n${model}`;
}

function mockSettings(
  initial: typeof baseSettings = baseSettings,
  modelsByUrl: Record<string, string[]> = {},
) {
  let current = { ...initial, llmEndpoints: initial.llmEndpoints.map((ep) => ({ ...ep })) };
  mockInvoke.mockImplementation(
    async (cmd: string, args?: { settings?: typeof baseSettings; endpoint?: { url?: string } }) => {
      if (cmd === "get_settings") return { ...current, calendarIcalFeeds: [] };
      if (cmd === "update_settings") {
        current = { ...(args?.settings ?? current), calendarIcalFeeds: [] };
        return current;
      }
      if (cmd === "llm_list_models") {
        const url = args?.endpoint?.url ?? "";
        return (modelsByUrl[url] ?? []).map((id) => ({ id }));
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
    },
  );
  return {
    setCurrent(next: typeof baseSettings) {
      current = { ...next, llmEndpoints: next.llmEndpoints.map((ep) => ({ ...ep })) };
    },
  };
}

describe("subagent endpoint setting", () => {
  afterEach(() => {
    cleanup();
    mockInvoke.mockReset();
    listeners.clear();
  });

  it("defaults to unused and saves the chosen registered model", async () => {
    mockSettings();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));

    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe("");
    expect(screen.getByRole("group", { name: "接続先 1" })).toBeTruthy();
    expect(screen.getByRole("group", { name: "接続先 2" })).toBeTruthy();

    fireEvent.change(select, { target: { value: optionValue(1, "fast") } });
    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));

    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
      expect(saves.length).toBeGreaterThan(0);
    });
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const saved = saves[saves.length - 1]?.[1] as {
      settings: { llmSubagentEndpoint: number; llmSubagentModel: string };
    };
    expect(saved.settings.llmSubagentEndpoint).toBe(1);
    expect(saved.settings.llmSubagentModel).toBe("fast");
  });

  it("lists fetched models and keeps a saved subagent model that is no longer listed", async () => {
    mockSettings(
      { ...baseSettings, llmSubagentEndpoint: 1, llmSubagentModel: "tiny" },
      { "http://127.0.0.1:11435/v1": ["fast", "other"] },
    );
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    await waitFor(() => {
      expect(screen.getByRole("option", { name: "other" })).toBeTruthy();
    });
    expect(screen.getByRole("option", { name: "tiny" })).toBeTruthy();
    expect(select.value).toBe(optionValue(1, "tiny"));
  });

  it("clears the selection when the chosen endpoint is removed", async () => {
    mockSettings({ ...baseSettings, llmSubagentEndpoint: 1, llmSubagentModel: "fast" });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));

    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe(optionValue(1, "fast"));

    fireEvent.click(screen.getAllByRole("button", { name: "削除" })[1]);
    expect(
      (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
        .value,
    ).toBe("");
  });

  it("shifts the subagent index when an earlier endpoint is removed", async () => {
    mockSettings({
      ...baseSettings,
      llmEndpoints: [
        { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local", priority: false },
        { url: "http://127.0.0.1:11435/v1", apiKey: "", model: "fast", priority: false },
        { url: "http://127.0.0.1:11436/v1", apiKey: "", model: "tiny", priority: false },
      ],
      llmSubagentEndpoint: 2,
      llmSubagentModel: "tiny",
    });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    fireEvent.click(screen.getAllByRole("button", { name: "削除" })[0]);
    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe(optionValue(1, "tiny"));
  });

  it("clears the selection as soon as the chosen endpoint URL is emptied", async () => {
    mockSettings({ ...baseSettings, llmSubagentEndpoint: 1, llmSubagentModel: "fast" });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));

    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe(optionValue(1, "fast"));

    fireEvent.change(screen.getByRole("textbox", { name: "接続先 2 のベース URL" }), {
      target: { value: "" },
    });
    expect(
      (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
        .value,
    ).toBe("");
  });

  it("treats a missing saved endpoint as unused", async () => {
    mockSettings({ ...baseSettings, llmSubagentEndpoint: 4, llmSubagentModel: "tiny" });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe("");
  });

  it("refreshes the subagent selection after a chat settings update", async () => {
    const store = mockSettings({
      ...baseSettings,
      llmSubagentEndpoint: 0,
      llmSubagentModel: "local",
    });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe(optionValue(0, "local"));

    store.setCurrent({
      ...baseSettings,
      llmSubagentEndpoint: 1,
      llmSubagentModel: "fast",
    });
    listeners.get("settings-updated")?.();
    await waitFor(() => {
      expect(
        (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
          .value,
      ).toBe(optionValue(1, "fast"));
    });

    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
      expect(saves.length).toBeGreaterThan(0);
    });
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const saved = saves[saves.length - 1]?.[1] as {
      settings: { llmSubagentEndpoint: number; llmSubagentModel: string };
    };
    expect(saved.settings.llmSubagentEndpoint).toBe(1);
    expect(saved.settings.llmSubagentModel).toBe("fast");
  });

  it("keeps a later chat subagent change after a connection test following a subagent edit", async () => {
    const store = mockSettings({
      ...baseSettings,
      llmSubagentEndpoint: 0,
      llmSubagentModel: "local",
    });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe(optionValue(0, "local"));

    fireEvent.change(select, { target: { value: optionValue(1, "fast") } });
    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の接続テスト" }));
    await screen.findByText("接続できました。");

    store.setCurrent({
      ...baseSettings,
      llmSubagentEndpoint: 0,
      llmSubagentModel: "local",
    });
    listeners.get("settings-updated")?.();
    await waitFor(() => {
      expect(
        (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
          .value,
      ).toBe(optionValue(0, "local"));
    });

    const savesBefore = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings").length;
    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
      expect(saves.length).toBeGreaterThan(savesBefore);
    });
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const saved = saves[saves.length - 1]?.[1] as {
      settings: { llmSubagentEndpoint: number; llmSubagentModel: string };
    };
    expect(saved.settings.llmSubagentEndpoint).toBe(0);
    expect(saved.settings.llmSubagentModel).toBe("local");
  });

  it("keeps a later chat subagent change after a connection test following an endpoint removal", async () => {
    const store = mockSettings({
      ...baseSettings,
      llmSubagentEndpoint: 1,
      llmSubagentModel: "fast",
    });
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const select = (await screen.findByRole("combobox", {
      name: "サブエージェントの接続先",
    })) as HTMLSelectElement;
    expect(select.value).toBe(optionValue(1, "fast"));

    fireEvent.click(screen.getAllByRole("button", { name: "削除" })[1]);
    expect(
      (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
        .value,
    ).toBe("");

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の接続テスト" }));
    await screen.findByText("接続できました。");

    store.setCurrent({
      ...baseSettings,
      llmEndpoints: [
        { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local", priority: false },
      ],
      llmSubagentEndpoint: 0,
      llmSubagentModel: "local",
    });
    listeners.get("settings-updated")?.();
    await waitFor(() => {
      expect(
        (screen.getByRole("combobox", { name: "サブエージェントの接続先" }) as HTMLSelectElement)
          .value,
      ).toBe(optionValue(0, "local"));
    });

    const savesBefore = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings").length;
    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    await waitFor(() => {
      const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
      expect(saves.length).toBeGreaterThan(savesBefore);
    });
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const saved = saves[saves.length - 1]?.[1] as {
      settings: { llmSubagentEndpoint: number; llmSubagentModel: string };
    };
    expect(saved.settings.llmSubagentEndpoint).toBe(0);
    expect(saved.settings.llmSubagentModel).toBe("local");
  });
});
