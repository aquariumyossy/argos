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
  llmModel: "",
  llmTimeoutMs: 120000,
  llmMaxContextTokens: 120000,
  llmSystemPrompt: "独自のシステムプロンプトです。",
  llmThinking: "on" as const,
  llmMaxToolRounds: 8,
  llmSearchTopK: 8,
  searxngUrl: "",
  searxngTimeoutMs: 8000,
  llmWebSearchTopK: 5,
  officeRevisionAuthor: "",
  officeSelfCheck: true,
};

function install(overrides: Partial<typeof baseSettings> = {}) {
  const current = { ...baseSettings, ...overrides, calendarIcalFeeds: [] as [] };
  mockInvoke.mockImplementation(async (cmd: string, args?: { settings?: typeof current }) => {
    if (cmd === "get_settings") return { ...current, calendarIcalFeeds: [] };
    if (cmd === "update_settings") return { ...args?.settings, calendarIcalFeeds: [] };
    if (
      cmd === "list_folders" ||
      cmd === "list_exclude_paths" ||
      cmd === "list_search_words" ||
      cmd === "mail_list_folders"
    ) {
      return [];
    }
    if (cmd === "mail_indexed_count" || cmd === "calendar_event_count") return 0;
    if (cmd === "calendar_list_folders") return [];
    if (cmd === "get_lan_ip_hint") return null;
    return null;
  });
}

function field(name: string): HTMLInputElement {
  return screen.getByRole("spinbutton", { name }) as HTMLInputElement;
}

async function openTab(name: string) {
  fireEvent.click(await screen.findByRole("button", { name }));
}

describe("settings numeric fields", () => {
  afterEach(() => {
    cleanup();
    mockInvoke.mockReset();
  });

  it("lets a context length be cleared and retyped, and clamps on blur and save", async () => {
    install();
    render(<Settings />);
    await openTab("ローカルLLM");

    const context = field("コンテキスト上限（トークン）");
    expect(context.value).toBe("120000");
    fireEvent.change(context, { target: { value: "" } });
    expect(context.value).toBe("");
    fireEvent.change(context, { target: { value: "2" } });
    expect(context.value).toBe("2");
    fireEvent.change(context, { target: { value: "260000" } });
    expect(context.value).toBe("260000");
    expect(mockInvoke).not.toHaveBeenCalledWith("update_settings", expect.anything());

    fireEvent.blur(context);
    expect(context.value).toBe("260000");

    const topK = field("インデックス検索の件数");
    expect(topK.value).toBe("8");
    fireEvent.change(topK, { target: { value: "" } });
    expect(topK.value).toBe("");
    fireEvent.change(topK, { target: { value: "1" } });
    expect(topK.value).toBe("1");
    fireEvent.change(topK, { target: { value: "99" } });
    expect(topK.value).toBe("99");
    fireEvent.blur(topK);
    expect(topK.value).toBe("16");

    fireEvent.change(context, { target: { value: "2" } });
    expect(context.value).toBe("2");
    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    const saved = saves[saves.length - 1];
    expect(saved?.[1]).toMatchObject({
      settings: { llmMaxContextTokens: 16384, llmSearchTopK: 16 },
    });
    expect(context.value).toBe("16384");
  });

  it("uses the same on/off selector as thinking for the office self-check", async () => {
    install();
    render(<Settings />);
    await openTab("ローカルLLM");

    const selfCheck = screen.getByRole("combobox", {
      name: "仕上がりの画像セルフチェック（Word/Excel）",
    }) as HTMLSelectElement;
    expect(selfCheck.value).toBe("on");
    expect(
      Array.from(selfCheck.options).map((option) => option.textContent),
    ).toEqual(["オン", "オフ"]);
    expect(
      screen.queryByRole("checkbox", {
        name: "仕上がりの画像セルフチェック（Word/Excel）",
      }),
    ).toBeNull();
    expect(
      screen.queryByText("Word・Excelの仕上がりを画像で確かめる（画像を読めるモデルのみ）"),
    ).toBeNull();
    expect(
      screen.getByText(
        "オンのとき、作成または編集のあとページ画像を見て書式を確かめます。オフでは Office も画像も使いません。",
      ),
    ).toBeTruthy();

    fireEvent.change(selfCheck, { target: { value: "off" } });
    expect(selfCheck.value).toBe("off");
    fireEvent.click(screen.getByRole("button", { name: "設定を保存" }));
    const saves = mockInvoke.mock.calls.filter((call) => call[0] === "update_settings");
    expect(saves[saves.length - 1]?.[1]).toMatchObject({
      settings: { officeSelfCheck: false },
    });
  });

  it("clamps font size and popup width on blur, and a cleared sync interval becomes 0", async () => {
    install();
    render(<Settings />);
    await openTab("各種設定");

    const font = field("フォントサイズ");
    expect(font.value).toBe("16");
    fireEvent.change(font, { target: { value: "" } });
    expect(font.value).toBe("");
    fireEvent.change(font, { target: { value: "8" } });
    expect(font.value).toBe("8");
    fireEvent.blur(font);
    expect(font.value).toBe("11");
    fireEvent.change(font, { target: { value: "30" } });
    fireEvent.blur(font);
    expect(font.value).toBe("24");

    const width = field("検索ポップアップの初期幅（px）");
    expect(width.value).toBe("600");
    fireEvent.change(width, { target: { value: "4" } });
    expect(width.value).toBe("4");
    fireEvent.blur(width);
    expect(width.value).toBe("320");

    await openTab("メール設定");
    const interval = field("自動同期間隔（秒・0 で手動のみ）");
    fireEvent.change(interval, { target: { value: "" } });
    expect(interval.value).toBe("");
    fireEvent.blur(interval);
    expect(interval.value).toBe("0");
  });

  it("normalizes out-of-range numbers when settings are loaded", async () => {
    install({
      maxResults: 0,
      fontSize: 99,
      popupWidth: 50,
      popupHeight: 10,
      remoteServerPort: 0,
      remoteTimeoutMs: 1,
      mailDaysBack: 9000,
      mailSyncIntervalSecs: 9_999_999,
      calendarDaysBack: 999,
      calendarDaysAhead: 0,
      calendarSyncIntervalSecs: 9_999_999,
      llmTimeoutMs: 1,
      llmMaxContextTokens: 1000,
      llmSearchTopK: 99,
      searxngTimeoutMs: 1,
      llmWebSearchTopK: 0,
    });
    render(<Settings />);

    await openTab("各種設定");
    expect(field("検索結果表示数").value).toBe("1");
    expect(field("フォントサイズ").value).toBe("24");
    expect(field("検索ポップアップの初期幅（px）").value).toBe("320");
    expect(field("検索ポップアップの初期高さ（px）").value).toBe("280");

    await openTab("ローカルLLM");
    expect(field("タイムアウト（ミリ秒）").value).toBe("5000");
    expect(field("コンテキスト上限（トークン）").value).toBe("16384");
    expect(field("インデックス検索の件数").value).toBe("16");
    expect(field("SearXNG タイムアウト（ミリ秒）").value).toBe("5000");
    expect(field("ウェブ検索の件数").value).toBe("1");

    await openTab("メール設定");
    expect(field("同期対象の期間（日）").value).toBe("3650");
    expect(field("自動同期間隔（秒・0 で手動のみ）").value).toBe("604800");

    await openTab("予定表");
    expect(field("過去（日）").value).toBe("365");
    expect(field("未来（日）").value).toBe("1");
    expect(field("自動同期間隔（秒・0 で手動のみ）").value).toBe("604800");

    await openTab("インデックス共有");
    expect(field("ポート").value).toBe("1");
    expect(field("タイムアウト（ms）").value).toBe("500");
  });
});
