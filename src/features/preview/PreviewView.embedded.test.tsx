import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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
  mockInvoke.mockImplementation(async (cmd: string, args?: { path?: string }) => {
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      const path = args?.path || target.path;
      return {
        units: [
          {
            id: "p1",
            title: path.startsWith("outlook:")
              ? "受信メール"
              : path.toLowerCase().startsWith("chatwork:")
                ? "進捗"
                : "契約書",
            snippet: "抜粋本文",
            path,
            score: 1,
            source: path.startsWith("outlook:") ? "outlook" : "",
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

  it("ignores chat disclosures outside the pane and still blocks a menu inside it", async () => {
    render(
      <div>
        <button type="button" aria-expanded="true">
          見出し
        </button>
        <aside data-chat-preview-pane>
          <PreviewView embedded target={target} onClose={() => {}} />
        </aside>
      </div>,
    );
    const body = await screen.findByText("抜粋本文");
    fireEvent.keyDown(body, { key: "Enter" });
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("open_hit", { path: target.path });
    });

    mockInvoke.mockClear();
    const menu = document.createElement("button");
    menu.setAttribute("aria-expanded", "true");
    document.querySelector("[data-chat-preview-pane]")?.appendChild(menu);
    fireEvent.keyDown(body, { key: "Enter" });
    fireEvent.keyDown(body, { key: "ArrowRight" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("open_hit", expect.anything());
    menu.remove();
  });

  it("opens a chatwork citation without llm_attached_file_path", async () => {
    render(
      <aside data-chat-preview-pane>
        <PreviewView
          embedded
          target={{
            ...target,
            path: "chatwork:10/20",
            sourceId: "src-1",
            title: "進捗",
          }}
          onClose={() => {}}
        />
      </aside>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Chatworkで開く" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("open_hit", { path: "chatwork:10/20" });
    });
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "llm_attached_file_path",
      expect.anything(),
    );
  });

  it("opens an outlook citation without resolving it as a file", async () => {
    render(
      <aside data-chat-preview-pane>
        <PreviewView
          embedded
          target={{
            ...target,
            path: "outlook:store/entry",
            sourceId: "mail-1",
            title: "受信メール",
          }}
          onClose={() => {}}
        />
      </aside>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Outlookで開く" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("open_hit", { path: "outlook:store/entry" });
    });
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "llm_attached_file_path",
      expect.anything(),
    );
  });
});
