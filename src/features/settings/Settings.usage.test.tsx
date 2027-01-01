import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { usageSections } from "../../usage/usageGuide";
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

describe("操作方法", () => {
  afterEach(() => {
    cleanup();
    mockInvoke.mockReset();
  });

  it("shows the shared usage sections and not the old long guide", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") {
        return {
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
      }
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
      return null;
    });

    render(<Settings />);
    const panel = await screen.findByRole("region", { name: "操作方法" });
    const overview = panel.querySelector(".howto-overview");
    expect(overview).toBeTruthy();
    expect(overview?.tagName).toBe("SECTION");
    expect(overview?.querySelector("details")).toBeNull();
    expect(overview?.textContent).toContain("Argosとは");
    expect(overview?.textContent).toContain("法律実務向けのローカルAIエージェントハーネス");
    expect(overview?.textContent).toContain("日本語の全文検索");
    expect(overview?.textContent).toContain("最初にやること");
    expect(panel.textContent).toContain("Ctrl+Alt+C");
    expect(panel.textContent).toContain("ひな形から作る");
    expect(overview?.textContent).toContain("フォルダ設定で、検索するフォルダを追加する。");
    expect(overview?.textContent).toContain(
      "チャットに書いた内容は、利用者が設定した LLM の接続先へだけ送ります。",
    );
    expect(overview?.textContent).toContain("チャットに貼った URL");
    expect(overview?.textContent).toContain("モデルが読むページも直接開きます");
    expect(overview?.textContent).toContain("ダウンロードは要りません");
    expect(overview?.textContent).toContain(
      "利用者が同意したときだけ置き換えるよう、AI に指示しています。",
    );
    const firstFold = panel.querySelector("details");
    expect(firstFold).toBeTruthy();
    expect(
      (overview as Element).compareDocumentPosition(firstFold as Node) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    for (const section of usageSections) {
      expect(panel.textContent).toContain(section.title);
      expect(panel.textContent).toContain(section.body);
    }
    expect(screen.queryByText("検索のコツ")).toBeNull();
    expect(screen.queryByRole("button", { name: "Ollama" })).toBeNull();
  });
});
