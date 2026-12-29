import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";
import { answerConfirm } from "../../components/confirmDialogTestHelpers";

const { mockInvoke } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(),
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setTitle: async () => {} }),
}));

const textTarget = {
  origin: "search" as const,
  path: "C:/docs/契約書.txt",
  title: "契約書",
  paragraphId: "p1",
  fallbackBody: "抜粋本文",
  query: "契約",
};

const imageTarget = {
  origin: "chat" as const,
  kind: "image",
  sourceId: "s1",
  path: "C:/docs/手書きメモ.png",
  title: "手書きメモ.png",
  paragraphId: "p1",
  fallbackBody: "読み取った本文",
  query: "",
};

const saved = "C:/docs/手書きメモ.md";

beforeEach(() => {
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: { overwrite?: boolean }) => {
    switch (cmd) {
      case "get_settings":
        return { fontSize: 14 };
      case "preview_file":
        return {
          units: [
            {
              id: "p1",
              title: "契約書",
              snippet: "抜粋本文",
              path: textTarget.path,
              score: 1,
              source: "",
              previewText: "抜粋本文",
            },
          ],
          excerpt: false,
          matchIds: ["p1"],
        };
      case "llm_image_source_group":
        return { title: imageTarget.title, path: imageTarget.path, canSave: true, pages: [] };
      case "llm_save_source_transcript":
        return args?.overwrite
          ? { path: saved, existed: true, written: true }
          : { path: saved, existed: true, written: false };
      case "ocr_page_marks":
      case "list_notes":
      case "llm_list_threads":
        return [];
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

function commands() {
  return mockInvoke.mock.calls.map((call) => call[0]);
}

describe("Enter on a button in the preview window", () => {
  // A browser clicks the focused button unless keydown was cancelled.
  function pressEnterOn(button: HTMLElement) {
    button.focus();
    expect(fireEvent.keyDown(button, { key: "Enter" })).toBe(true);
    fireEvent.click(button);
  }

  it.each([
    ["閉じる", "hide_preview_window"],
    ["フォルダを開く", "open_containing_folder"],
  ])("runs %s and does not open the hit", async (name, command) => {
    render(<PreviewView target={textTarget} />);
    expect(await screen.findByText("抜粋本文")).toBeTruthy();
    pressEnterOn(screen.getByRole("button", { name }));
    await waitFor(() => expect(commands()).toContain(command));
    expect(commands()).not.toContain("open_hit");
  });

  it("still opens the hit when no control has focus", async () => {
    render(<PreviewView target={textTarget} />);
    expect(await screen.findByText("抜粋本文")).toBeTruthy();
    fireEvent.keyDown(window, { key: "Enter" });
    await waitFor(() => expect(commands()).toContain("open_hit"));
  });
});

describe("overwriting a saved transcript", () => {
  async function askToOverwrite() {
    render(<PreviewView target={imageTarget} />);
    fireEvent.click(await screen.findByRole("button", { name: "書き起こしを保存" }));
    return screen.findByRole("alertdialog", { name: "書き起こしを上書き" });
  }

  function overwrites() {
    return mockInvoke.mock.calls.filter(
      (call) => call[0] === "llm_save_source_transcript" && call[1].overwrite,
    );
  }

  it("names the file before writing over it", async () => {
    const dialog = await askToOverwrite();
    expect(dialog.textContent).toContain(saved);
    expect(overwrites()).toHaveLength(0);
  });

  it.each(["キャンセル", "Escape"] as const)("leaves the file on %s", async (answer) => {
    await askToOverwrite();
    await answerConfirm(answer);
    expect(overwrites()).toHaveLength(0);
    expect(commands()).not.toContain("hide_preview_window");
  });

  it("writes over it on 上書き", async () => {
    await askToOverwrite();
    await answerConfirm("上書き");
    await waitFor(() => expect(overwrites()).toHaveLength(1));
  });
});

describe("Esc with a destination menu open in the preview window", () => {
  it.each(["ノートにキープ", "チャットに送る"])(
    "closes only the %s menu and returns focus to its button",
    async (name) => {
      render(<PreviewView target={textTarget} />);
      expect(await screen.findByText("抜粋本文")).toBeTruthy();
      const trigger = screen.getByRole("button", { name });
      trigger.focus();
      fireEvent.click(trigger);
      const menu = await screen.findByRole("menu");

      fireEvent.keyDown(within(menu).getAllByRole("menuitem")[0], { key: "Escape" });
      expect(screen.queryByRole("menu")).toBeNull();
      expect(document.activeElement).toBe(trigger);
      expect(commands()).not.toContain("hide_preview_window");

      fireEvent.keyDown(trigger, { key: "Escape" });
      expect(commands()).toContain("hide_preview_window");
    },
  );
});
