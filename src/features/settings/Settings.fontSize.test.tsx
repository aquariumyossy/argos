import { cleanup, render, waitFor } from "@testing-library/react";
import settingsCss from "./settings.css?raw";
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

afterEach(() => {
  cleanup();
  mockInvoke.mockReset();
  document.documentElement.style.fontSize = "";
});

describe("settings font size", () => {
  it("scales settings text with rem and applies the window font size", async () => {
    expect(settingsCss).not.toMatch(/font-size:\s*\d+px/);
    expect(settingsCss).toMatch(
      /button\.help-tip-btn\s*\{[^}]*width:\s*calc\(24 \* 1rem \/ 14\)/s,
    );
    expect(settingsCss).toMatch(
      /button\.help-tip-btn\s*\{[^}]*font-size:\s*calc\(13 \* 1rem \/ 14\)/s,
    );
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") {
        return {
          shortcut: "Ctrl+Alt+A",
          notesShortcut: "Ctrl+Alt+N",
          maxResults: 10,
          fontSize: 20,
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
        cmd === "llm_list_models"
      ) {
        return [];
      }
      if (cmd === "routine_pending_count") return 0;
      if (cmd === "chat_unread_snapshot") return { count: 0, threadIds: [] };
      return null;
    });

    render(<Settings />);
    await waitFor(() => {
      expect(document.documentElement.style.fontSize).toBe("20px");
    });
    const root = document.querySelector(".settings") as HTMLElement;
    expect(root.style.fontSize).toBe("20px");
  });
});
