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
    expect(screen.getByRole("button", { name: "接続先 1 の優先" }).textContent).toBe(
      "優先なし",
    );
    expect(screen.getByRole("button", { name: "接続先 2 の優先" }).textContent).toBe(
      "優先なし",
    );
    expect(saved.settings.llmEndpoints).toEqual([
      { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local", priority: false },
      { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "other", priority: false },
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

  function settingsInvoke(
    initial: {
      llmEndpoints?: { url: string; apiKey: string; model: string; priority?: boolean }[];
      llmAutoSwitch?: boolean;
    },
  ) {
    mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof baseSettings }) => {
      if (cmd === "get_settings") {
        return { ...baseSettings, calendarIcalFeeds: [], ...initial };
      }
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

  function priorityLabel(name: string): string {
    return screen.getByRole("button", { name }).textContent ?? "";
  }

  it("marks one endpoint as priority, switches it, and clears it", async () => {
    settingsInvoke({
      llmEndpoints: [
        { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local" },
        { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "other", priority: true },
      ],
      llmAutoSwitch: true,
    });

    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    expect(priorityLabel("接続先 1 の優先")).toBe("優先なし");
    expect(priorityLabel("接続先 2 の優先")).toBe("優先");
    expect(screen.queryByRole("combobox", { name: "接続先 1 の優先" })).toBeNull();
    expect(screen.queryByText("優先", { selector: "span.field-label" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の優先" }));
    expect(priorityLabel("接続先 1 の優先")).toBe("優先");
    expect(priorityLabel("接続先 2 の優先")).toBe("優先なし");

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の優先" }));
    expect(priorityLabel("接続先 1 の優先")).toBe("優先なし");
    expect(priorityLabel("接続先 2 の優先")).toBe("優先なし");

    fireEvent.click(screen.getByRole("button", { name: "接続先 2 の優先" }));
    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    await screen.findByText(/設定を保存しました/);
    const marked = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const markedSettings = marked[marked.length - 1]?.[1] as {
      settings: { llmEndpoints: { url: string; priority: boolean }[] };
    };
    expect(markedSettings.settings.llmEndpoints.map((ep) => ep.priority)).toEqual([false, true]);

    fireEvent.click(screen.getAllByRole("button", { name: "削除" })[1]);
    expect(screen.queryByRole("button", { name: "接続先 2 の優先" })).toBeNull();
    expect(priorityLabel("接続先 1 の優先")).toBe("優先なし");

    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    const cleared = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const clearedSettings = cleared[cleared.length - 1]?.[1] as {
      settings: { llmBaseUrl: string; llmModel: string; llmEndpoints: { priority: boolean }[] };
    };
    expect(clearedSettings.settings.llmEndpoints).toHaveLength(1);
    expect(clearedSettings.settings.llmEndpoints[0]?.priority).toBe(false);
    expect(clearedSettings.settings.llmBaseUrl).toBe("http://127.0.0.1:11434/v1");
    expect(clearedSettings.settings.llmModel).toBe("local");
  });

  it("collapses stored duplicate priorities to the first endpoint", async () => {
    settingsInvoke({
      llmEndpoints: [
        { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "first", priority: true },
        { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "second", priority: true },
      ],
    });

    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    expect(priorityLabel("接続先 1 の優先")).toBe("優先");
    expect(priorityLabel("接続先 2 の優先")).toBe("優先なし");
  });

  function endpointCard(index: number): HTMLElement {
    const field = screen.getByRole("textbox", { name: `接続先 ${index} のベース URL` });
    const card = field.closest(".llm-endpoint");
    if (!(card instanceof HTMLElement)) throw new Error(`missing card ${index}`);
    return card;
  }

  it("shows each connection test result beside that row and not in the page banner", async () => {
    mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof baseSettings; endpoint?: { url: string } }) => {
      if (cmd === "get_settings") {
        return {
          ...baseSettings,
          calendarIcalFeeds: [],
          llmEndpoints: [
            { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local" },
            { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "other" },
          ],
        };
      }
      if (cmd === "update_settings") return { ...args?.settings, calendarIcalFeeds: [] };
      if (cmd === "llm_test_connection") {
        if (args?.endpoint?.url.includes("8080")) {
          throw new Error("timeout");
        }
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
    fireEvent.click(await screen.findByRole("button", { name: "接続先 1 の接続テスト" }));
    const first = await screen.findByRole("status", { name: "接続先 1 の接続テスト結果" });
    expect(first.textContent).toBe("接続できました。");
    const firstButton = screen.getByRole("button", { name: "接続先 1 の接続テスト" });
    expect(firstButton.nextElementSibling).toBe(first);
    expect(endpointCard(1).contains(first)).toBe(true);
    expect(document.querySelector("#panel-llm > section > .msg")).toBeNull();
    expect(
      [...document.querySelectorAll("#panel-llm .msg")].some((node) =>
        (node.textContent ?? "").includes("接続できました。"),
      ),
    ).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "接続先 2 の接続テスト" }));
    const second = await screen.findByRole("status", { name: "接続先 2 の接続テスト結果" });
    expect(second.textContent).toBe("LLM 接続テスト失敗: timeout");
    expect(endpointCard(2).contains(second)).toBe(true);
    expect(screen.getByRole("status", { name: "接続先 1 の接続テスト結果" }).textContent).toBe(
      "接続できました。",
    );
  });

  it("keeps overlapping connection tests on their own rows", async () => {
    const pending = new Map<string, (value: { message: string; loopback: boolean; models: [] }) => void>();
    mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof baseSettings; endpoint?: { url: string } }) => {
      if (cmd === "get_settings") {
        return {
          ...baseSettings,
          calendarIcalFeeds: [],
          llmEndpoints: [
            { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "local" },
            { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "other" },
          ],
        };
      }
      if (cmd === "update_settings") return { ...args?.settings, calendarIcalFeeds: [] };
      if (cmd === "llm_test_connection") {
        const url = args?.endpoint?.url ?? "";
        return await new Promise<{ message: string; loopback: boolean; models: [] }>((resolve) => {
          pending.set(url, resolve);
        });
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
    fireEvent.click(await screen.findByRole("button", { name: "接続先 1 の接続テスト" }));
    await screen.findByRole("status", { name: "接続先 1 の接続テスト結果" });
    expect(
      (screen.getByRole("button", { name: "接続先 1 の接続テスト" }) as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (screen.getByRole("button", { name: "接続先 2 の接続テスト" }) as HTMLButtonElement).disabled,
    ).toBe(false);

    fireEvent.click(screen.getByRole("button", { name: "接続先 2 の接続テスト" }));
    await screen.findByRole("status", { name: "接続先 2 の接続テスト結果" });
    expect(screen.getByRole("status", { name: "接続先 1 の接続テスト結果" }).textContent).toBe(
      "接続先 1 をテスト中…",
    );
    expect(screen.getByRole("status", { name: "接続先 2 の接続テスト結果" }).textContent).toBe(
      "接続先 2 をテスト中…",
    );

    await waitFor(() => {
      expect(pending.has("http://127.0.0.1:8080/v1")).toBe(true);
      expect(pending.has("http://127.0.0.1:11434/v1")).toBe(true);
    });
    pending.get("http://127.0.0.1:8080/v1")?.({
      message: "接続先 2 は応答しました。",
      loopback: true,
      models: [],
    });
    await waitFor(() => {
      expect(screen.getByRole("status", { name: "接続先 2 の接続テスト結果" }).textContent).toBe(
        "接続先 2 は応答しました。",
      );
    });
    expect(screen.getByRole("status", { name: "接続先 1 の接続テスト結果" }).textContent).toBe(
      "接続先 1 をテスト中…",
    );

    pending.get("http://127.0.0.1:11434/v1")?.({
      message: "接続先 1 は応答しました。",
      loopback: true,
      models: [],
    });
    await waitFor(() => {
      expect(screen.getByRole("status", { name: "接続先 1 の接続テスト結果" }).textContent).toBe(
        "接続先 1 は応答しました。",
      );
    });
    expect(screen.getByRole("status", { name: "接続先 2 の接続テスト結果" }).textContent).toBe(
      "接続先 2 は応答しました。",
    );
    expect(endpointCard(1).contains(screen.getByRole("status", { name: "接続先 1 の接続テスト結果" }))).toBe(
      true,
    );
    expect(endpointCard(2).contains(screen.getByRole("status", { name: "接続先 2 の接続テスト結果" }))).toBe(
      true,
    );
  });

  function cardByModel(model: string): HTMLElement {
    const inputs = screen.getAllByRole("combobox").filter((node) => {
      const label = node.getAttribute("aria-label") ?? "";
      return label.endsWith("のモデル") && (node as HTMLInputElement).value === model;
    });
    const card = inputs[0]?.closest(".llm-endpoint");
    if (!(card instanceof HTMLElement)) throw new Error(`missing card for model ${model}`);
    return card;
  }

  function mockSharedUrlEndpoints() {
    const pending = new Map<
      string,
      (value: { message: string; loopback: boolean; models: [] }) => void
    >();
    mockInvoke.mockImplementation(
      async (
        cmd: string,
        args?: {
          settings?: typeof baseSettings;
          endpoint?: { url: string; model: string };
        },
      ) => {
        if (cmd === "get_settings") {
          return {
            ...baseSettings,
            calendarIcalFeeds: [],
            llmEndpoints: [
              { url: "http://127.0.0.1:11434/v1", apiKey: "", model: "other" },
              { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "m1" },
              { url: "http://127.0.0.1:8080/v1", apiKey: "", model: "m2" },
            ],
          };
        }
        if (cmd === "update_settings") return { ...args?.settings, calendarIcalFeeds: [] };
        if (cmd === "llm_test_connection") {
          const model = args?.endpoint?.model ?? "";
          if (model === "m2") {
            return { message: "接続先 m2 は応答しました。", loopback: true, models: [] };
          }
          return await new Promise<{ message: string; loopback: boolean; models: [] }>((resolve) => {
            pending.set(model, resolve);
          });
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
    return pending;
  }

  it("keeps a mid-test result on the same shared-URL row after deleting an earlier row", async () => {
    const pending = mockSharedUrlEndpoints();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    fireEvent.click(await screen.findByRole("button", { name: "接続先 2 の接続テスト" }));
    await screen.findByRole("status", { name: "接続先 2 の接続テスト結果" });
    expect(
      (screen.getByRole("button", { name: "接続先 2 の接続テスト" }) as HTMLButtonElement).disabled,
    ).toBe(true);

    fireEvent.click(screen.getAllByRole("button", { name: "削除" })[0]);
    await waitFor(() => {
      expect(screen.queryByRole("textbox", { name: "接続先 3 のベース URL" })).toBeNull();
    });
    const testingCard = cardByModel("m1");
    const otherCard = cardByModel("m2");
    expect(testingCard.textContent).toContain("テスト中…");
    expect(
      (testingCard.querySelector('button[aria-label$="の接続テスト"]') as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (otherCard.querySelector('button[aria-label$="の接続テスト"]') as HTMLButtonElement).disabled,
    ).toBe(false);
    expect(otherCard.textContent).not.toContain("テスト中…");

    await waitFor(() => {
      expect(pending.has("m1")).toBe(true);
    });
    pending.get("m1")?.({
      message: "接続先 m1 は応答しました。",
      loopback: true,
      models: [],
    });
    await waitFor(() => {
      expect(cardByModel("m1").textContent).toContain("接続先 m1 は応答しました。");
    });
    expect(cardByModel("m2").textContent).not.toContain("接続先 m1 は応答しました。");
    expect(
      (cardByModel("m1").querySelector('button[aria-label$="の接続テスト"]') as HTMLButtonElement)
        .disabled,
    ).toBe(false);
    expect(cardByModel("m1").textContent).not.toContain("テスト中…");
  });

  it("does not move a finished shared-URL result when deleting a row during another test", async () => {
    const pending = mockSharedUrlEndpoints();
    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    fireEvent.click(await screen.findByRole("button", { name: "接続先 3 の接続テスト" }));
    await screen.findByText("接続先 m2 は応答しました。");

    fireEvent.click(screen.getByRole("button", { name: "接続先 2 の接続テスト" }));
    await screen.findByRole("status", { name: "接続先 2 の接続テスト結果" });
    fireEvent.click(screen.getAllByRole("button", { name: "削除" })[0]);
    await waitFor(() => {
      expect(screen.queryByRole("combobox", { name: "接続先 3 のモデル" })).toBeNull();
    });

    expect(cardByModel("m2").textContent).toContain("接続先 m2 は応答しました。");
    expect(cardByModel("m1").textContent).toContain("テスト中…");
    expect(cardByModel("m1").textContent).not.toContain("接続先 m2 は応答しました。");
    expect(
      (cardByModel("m2").querySelector('button[aria-label$="の接続テスト"]') as HTMLButtonElement)
        .disabled,
    ).toBe(false);

    await waitFor(() => {
      expect(pending.has("m1")).toBe(true);
    });
    pending.get("m1")?.({
      message: "接続先 m1 は応答しました。",
      loopback: true,
      models: [],
    });
    await waitFor(() => {
      expect(cardByModel("m1").textContent).toContain("接続先 m1 は応答しました。");
    });
    expect(cardByModel("m2").textContent).toContain("接続先 m2 は応答しました。");
    expect(cardByModel("m2").textContent).not.toContain("接続先 m1 は応答しました。");
    expect(
      (cardByModel("m1").querySelector('button[aria-label$="の接続テスト"]') as HTMLButtonElement)
        .disabled,
    ).toBe(false);
  });

  function normalizeSavedLlmUrl(url: string): string {
    const trimmed = url.trim().replace(/\/+$/, "");
    if (!trimmed) return trimmed;
    const rest = trimmed.split("://")[1] ?? trimmed;
    return rest.includes("/") ? trimmed : `${trimmed}/v1`;
  }

  it("tests on the first click when save normalizes the connection URL", async () => {
    mockInvoke.mockImplementation(
      async (
        cmd: string,
        args?: {
          settings?: typeof baseSettings & {
            llmEndpoints?: { url: string; apiKey: string; model: string }[];
          };
          endpoint?: { url: string; model: string };
        },
      ) => {
        if (cmd === "get_settings") {
          return {
            ...baseSettings,
            calendarIcalFeeds: [],
            llmEndpoints: [{ url: "http://127.0.0.1:8000", apiKey: "", model: "local" }],
          };
        }
        if (cmd === "update_settings") {
          const endpoints = (args?.settings?.llmEndpoints ?? []).map((ep) => ({
            ...ep,
            url: normalizeSavedLlmUrl(ep.url),
          }));
          return {
            ...args?.settings,
            calendarIcalFeeds: [],
            llmEndpoints: endpoints,
            llmBaseUrl: endpoints[0]?.url ?? "",
          };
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

    render(<Settings />);
    fireEvent.click(await screen.findByRole("button", { name: "ローカルLLM" }));
    const url = (await screen.findByRole("textbox", {
      name: "接続先 1 のベース URL",
    })) as HTMLInputElement;
    expect(url.value).toBe("http://127.0.0.1:8000");

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の接続テスト" }));
    const result = await screen.findByRole("status", { name: "接続先 1 の接続テスト結果" });
    expect(result.textContent).toBe("接続できました。");
    expect(endpointCard(1).contains(result)).toBe(true);
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "llm_test_connection")).toHaveLength(1);
    expect(url.value).toBe("http://127.0.0.1:8000/v1");

    fireEvent.change(url, { target: { value: "http://127.0.0.1:8000/v1/" } });
    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の接続テスト" }));
    await waitFor(() => {
      expect(mockInvoke.mock.calls.filter((call) => call[0] === "llm_test_connection")).toHaveLength(
        2,
      );
    });
    expect(screen.getByRole("status", { name: "接続先 1 の接続テスト結果" }).textContent).toBe(
      "接続できました。",
    );
    expect(url.value).toBe("http://127.0.0.1:8000/v1");
  });

  it("lets the user switch models via ▼ after connection test without clearing the field", async () => {
    mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof baseSettings }) => {
      if (cmd === "get_settings") {
        return {
          ...baseSettings,
          calendarIcalFeeds: [],
          llmEndpoints: [
            {
              url: "http://100.65.231.111:8001/v1",
              apiKey: "secret",
              model: "muse-glimmer-1.5-30b",
            },
          ],
        };
      }
      if (cmd === "update_settings") return { ...args?.settings, calendarIcalFeeds: [] };
      if (cmd === "llm_test_connection") {
        return {
          message: "接続できました。",
          loopback: false,
          models: [
            { id: "muse-glimmer-1.5-30b" },
            { id: "other-model" },
            { id: "third-model" },
          ],
        };
      }
      if (cmd === "llm_list_models") return [];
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
    const model = screen.getByRole("combobox", {
      name: "接続先 1 のモデル",
    }) as HTMLInputElement;
    expect(model.value).toBe("muse-glimmer-1.5-30b");
    expect(
      screen.queryByRole("button", { name: "接続先 1 のモデル一覧を表示" }),
    ).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の接続テスト" }));
    await screen.findByText("接続できました。");

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 のモデル一覧を表示" }));
    const picker = screen.getByRole("listbox", { name: "接続先 1 のモデル" });
    expect(picker).toBeTruthy();
    const options = [...picker.querySelectorAll('[role="option"]')].map((node) => node.textContent);
    expect(options).toEqual(["muse-glimmer-1.5-30b", "other-model", "third-model"]);
    fireEvent.click(screen.getByRole("option", { name: "other-model" }));
    expect(model.value).toBe("other-model");
  });

  it("keeps model picker state separate across multiple connection cards", async () => {
    mockInvoke.mockImplementation(
      async (
        cmd: string,
        args?: {
          settings?: typeof baseSettings;
          endpoint?: { url: string; model: string };
        },
      ) => {
      if (cmd === "get_settings") {
        return {
          ...baseSettings,
          calendarIcalFeeds: [],
          llmEndpoints: [
            { url: "http://127.0.0.1:8001/v1", apiKey: "", model: "alpha" },
            { url: "http://127.0.0.1:8002/v1", apiKey: "", model: "beta" },
          ],
        };
      }
      if (cmd === "update_settings") return { ...args?.settings, calendarIcalFeeds: [] };
      if (cmd === "llm_test_connection") {
        const url = args?.endpoint?.url ?? "";
        if (url.includes("8001")) {
          return {
            message: "接続先 1 OK",
            loopback: true,
            models: [{ id: "alpha" }, { id: "alpha-alt" }],
          };
        }
        return {
          message: "接続先 2 OK",
          loopback: true,
          models: [{ id: "beta" }, { id: "beta-alt" }],
        };
      }
      if (cmd === "llm_list_models") return [];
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
    fireEvent.click(screen.getByRole("button", { name: "接続先 1 の接続テスト" }));
    await screen.findByText("接続先 1 OK");
    fireEvent.click(screen.getByRole("button", { name: "接続先 2 の接続テスト" }));
    await screen.findByText("接続先 2 OK");

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 のモデル一覧を表示" }));
    const firstPicker = screen.getByRole("listbox", { name: "接続先 1 のモデル" });
    expect([...firstPicker.querySelectorAll('[role="option"]')].map((node) => node.textContent)).toEqual([
      "alpha",
      "alpha-alt",
    ]);

    fireEvent.click(screen.getByRole("button", { name: "接続先 2 のモデル一覧を表示" }));
    expect(screen.getAllByRole("listbox")).toHaveLength(2);
    const secondOptions = screen
      .getByRole("listbox", { name: "接続先 2 のモデル" })
      .querySelectorAll('[role="option"]');
    expect([...secondOptions].map((node) => node.textContent)).toEqual(["beta", "beta-alt"]);
  });
});
