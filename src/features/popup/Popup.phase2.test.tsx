import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import popupCss from "./popup.css?raw";
import type { SearchHit } from "../preview/types";

const { mockInvoke, focusHandlers } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  focusHandlers: [] as Array<(event: { payload: boolean }) => void>,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async () => () => {},
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isMaximized: async () => false,
    onResized: async () => () => {},
    onFocusChanged: async (cb: (event: { payload: boolean }) => void) => {
      focusHandlers.push(cb);
      return () => {
        const index = focusHandlers.indexOf(cb);
        if (index >= 0) focusHandlers.splice(index, 1);
      };
    },
    minimize: async () => {},
    toggleMaximize: async () => {},
    startDragging: async () => {},
    startResizeDragging: async () => {},
  }),
}));

const fileHit: SearchHit = {
  id: "file-1",
  title: "準備書面.docx",
  snippet: "売掛金の本文",
  path: "C:/cases/準備書面.docx",
  score: 3,
  source: "local",
  previewText: "売掛金の本文です。",
  highlightTerms: ["売掛金"],
  docKind: "file",
  paragraphs: [
    {
      id: "p1",
      label: "段落",
      snippet: "売掛金の本文",
      score: 3,
    },
  ],
};

beforeEach(() => {
  focusHandlers.length = 0;
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string) => {
    if (cmd === "suggest_search_terms") return [];
    if (cmd === "search_query") return [fileHit];
    if (cmd === "list_folders") return [];
    if (cmd === "list_search_words") return [];
    if (cmd === "get_settings") return { fontSize: 14, calendarEnabled: false };
    if (cmd === "record_search_query") return null;
    if (cmd === "routine_pending_count") return 2;
    if (cmd === "chat_unread_snapshot") return { count: 3, threadIds: ["t1"] };
    if (cmd === "list_notes") return [{ id: "n1", title: "事件ノート" }];
    if (cmd === "get_active_note") return { id: "n1", title: "事件ノート" };
    if (cmd === "keep_to_note") {
      return {
        created: true,
        createdNote: true,
        note: { id: "n2", title: "無題のノート" },
      };
    }
    if (cmd === "llm_list_threads") return [{ id: "c1", title: "相談" }];
    if (cmd === "llm_get_active_thread") return { id: "c1", title: "相談" };
    if (cmd === "get_preview") return fileHit;
    if (cmd === "llm_attach_sources") {
      return {
        added: 1,
        skipped: 0,
        createdThread: false,
        thread: { id: "c1", title: "相談" },
      };
    }
    return null;
  });
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
});

async function search() {
  const { default: Popup } = await import("./Popup");
  render(<Popup />);
  const input = screen.getByRole("textbox");
  fireEvent.change(input, { target: { value: "売掛金" } });
  await waitFor(() => {
    expect(screen.getByText("準備書面.docx")).toBeTruthy();
  });
}

describe("Popup Phase 2 H4", () => {
  it("uses a folder icon for the folder filter instead of @", async () => {
    await search();
    const folder = screen.getByRole("button", { name: "検索対象フォルダを絞る" });
    expect(folder.textContent).not.toContain("@");
    expect(folder.querySelector("svg")).toBeTruthy();
  });

  it("puts 行動予定 and unread badges on the bottom navigation", async () => {
    await search();
    expect(await screen.findByRole("button", { name: "行動予定（確認待ち 2）" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "チャット（未読 3）" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "行動予定（確認待ち 2）" }));
    await waitFor(() => {
      expect(mockInvoke.mock.calls.map((call) => call[0])).toContain("show_routines_window");
    });
  });

  it("keeps secondary row actions in the DOM and reveals them on the active row", async () => {
    expect(popupCss).toMatch(
      /\.hit:not\(\.active\):not\(:hover\):not\(:focus-within\) \.hit-action-secondary/,
    );
    await search();
    const folder = screen.getByRole("button", { name: "フォルダを開く" });
    const rescope = screen.getByRole("button", { name: "このフォルダ内で再検索" });
    expect(folder.className).toContain("hit-action-secondary");
    expect(rescope.className).toContain("hit-action-secondary");
    folder.focus();
    expect(document.activeElement).toBe(folder);
  });

  it("offers ノートを開く on the keep notice and holds it while hovered", async () => {
    await search();
    fireEvent.click(screen.getAllByRole("button", { name: "ノートにキープ" })[0]);
    const menu = await screen.findByRole("menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "新しいノート" }));
    expect(await screen.findByText("新しいノートにキープした")).toBeTruthy();
    const open = screen.getByRole("button", { name: "ノートを開く" });
    fireEvent.mouseEnter(open.closest(".popup-keep-notice") as HTMLElement);
    vi.useFakeTimers();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(6000);
    });
    expect(screen.getByRole("button", { name: "ノートを開く" })).toBeTruthy();
    vi.useRealTimers();
    fireEvent.click(open);
    await waitFor(() => {
      expect(mockInvoke.mock.calls.map((call) => call[0])).toContain("show_notes_window");
    });
  });

  it("holds the keep notice while the open button is focused", async () => {
    expect(popupCss).toMatch(/\.popup-keep-notice-action\s*\{[^}]*flex-shrink:\s*0/s);
    expect(popupCss).toMatch(/\.popup-keep-notice-action\s*\{[^}]*white-space:\s*nowrap/s);
    await search();
    fireEvent.click(screen.getAllByRole("button", { name: "ノートにキープ" })[0]);
    const menu = await screen.findByRole("menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "新しいノート" }));
    expect(await screen.findByText("新しいノートにキープした")).toBeTruthy();
    const open = screen.getByRole("button", { name: "ノートを開く" });
    fireEvent.focus(open);
    vi.useFakeTimers();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(6000);
    });
    expect(screen.getByRole("button", { name: "ノートを開く" })).toBeTruthy();
    fireEvent.blur(open);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(6000);
    });
    expect(screen.queryByRole("button", { name: "ノートを開く" })).toBeNull();
    vi.useRealTimers();
  });

  it("dismisses the keep notice after the window loses and regains focus", async () => {
    await search();
    fireEvent.click(screen.getAllByRole("button", { name: "ノートにキープ" })[0]);
    const menu = await screen.findByRole("menu");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "新しいノート" }));
    expect(await screen.findByText("新しいノートにキープした")).toBeTruthy();
    await waitFor(() => {
      expect(focusHandlers.length).toBeGreaterThan(0);
    });
    await act(async () => {
      for (const handler of focusHandlers) handler({ payload: false });
    });
    vi.useFakeTimers();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(6000);
    });
    expect(screen.getByText("新しいノートにキープした")).toBeTruthy();
    await act(async () => {
      for (const handler of focusHandlers) handler({ payload: true });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(6000);
    });
    expect(screen.queryByText("新しいノートにキープした")).toBeNull();
    vi.useRealTimers();
  });
});
