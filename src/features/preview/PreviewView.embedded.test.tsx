import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";

const { mockInvoke, setTitle } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  setTitle: vi.fn(async () => {}),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(),
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ setTitle }),
}));

const target = {
  origin: "chat" as const,
  path: "C:/docs/契約書.txt",
  title: "契約書",
  paragraphId: "p1",
  fallbackBody: "抜粋本文",
  query: "契約",
};

beforeEach(() => {
  setTitle.mockClear();
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string) => {
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      return {
        units: [
          {
            id: "p1",
            title: "契約書",
            snippet: "抜粋本文",
            path: target.path,
            score: 1,
            source: "",
            previewText: "抜粋本文",
          },
        ],
        excerpt: false,
        matchIds: ["p1"],
      };
    }
    if (cmd === "ocr_page_marks") return [];
    return null;
  });
});

afterEach(() => {
  cleanup();
});

describe("embedded preview", () => {
  it("does not retitle the chat window and closes only from inside the pane", async () => {
    const onClose = vi.fn();
    render(
      <div>
        <textarea aria-label="メッセージ" />
        <aside data-chat-preview-pane>
          <PreviewView embedded target={target} onClose={onClose} />
        </aside>
      </div>,
    );
    expect(await screen.findByText("抜粋本文")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "閉じる" })).toBeNull();
    expect(document.querySelector(".preview-title")).toBeNull();
    expect(setTitle).not.toHaveBeenCalled();

    const composer = screen.getByRole("textbox", { name: "メッセージ" });
    composer.focus();
    fireEvent.keyDown(composer, { key: "Enter" });
    fireEvent.keyDown(composer, { key: "Escape" });
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.keyDown(window, { key: "ArrowRight" });
    fireEvent.keyDown(window, { key: "Enter", shiftKey: true });
    expect(onClose).not.toHaveBeenCalled();
    expect(mockInvoke).not.toHaveBeenCalledWith("hide_preview_window");
    expect(mockInvoke).not.toHaveBeenCalledWith("open_hit", expect.anything());

    const open = screen.getByRole("button", { name: "ファイルを開く" });
    open.focus();
    fireEvent.keyDown(open, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(mockInvoke).not.toHaveBeenCalledWith("hide_preview_window");
  });

  it("still retitles and hides the separate preview window", async () => {
    render(<PreviewView target={target} />);
    expect(await screen.findByText("抜粋本文")).toBeTruthy();
    expect(screen.getByRole("button", { name: "閉じる" })).toBeTruthy();
    await waitFor(() => {
      expect(setTitle).toHaveBeenCalledWith("契約書");
    });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(mockInvoke).toHaveBeenCalledWith("hide_preview_window");
  });
});
