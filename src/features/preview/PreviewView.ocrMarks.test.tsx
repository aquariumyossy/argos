import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import PreviewView from "./PreviewView";

const { handlers } = vi.hoisted(() => ({
  handlers: new Map<string, (event: { payload?: { path?: string } }) => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string) => {
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") return { units: [], excerpt: false, matchIds: [] };
    if (cmd === "ocr_page_marks") return [];
    if (cmd === "pdf_preview_info") {
      return { pageCount: 1, pages: [{ width: 200, height: 280 }] };
    }
    if (cmd === "pdf_preview_page") {
      return { mime: "image/jpeg", dataUrl: "data:image/jpeg;base64,AA==" };
    }
    return null;
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(),
  listen: vi.fn(
    async (
      name: string,
      callback: (event: { payload?: { path?: string } }) => void,
    ) => {
      handlers.set(name, callback);
      return () => {
        handlers.delete(name);
      };
    },
  ),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    setTitle: async () => {},
  }),
}));

afterEach(() => {
  handlers.clear();
  cleanup();
});

function markCalls(): number {
  return vi.mocked(invoke).mock.calls.filter((call) => call[0] === "ocr_page_marks").length;
}

describe("preview OCR marks", () => {
  it("reloads the open file when that file finishes, and ignores another file", async () => {
    const openPath = "C:/docs/終わった.pdf";
    render(
      <PreviewView
        target={{
          origin: "search",
          path: openPath,
          title: "終わった",
          query: "",
        }}
      />,
    );
    await waitFor(() => {
      expect(handlers.has("ocr-file-finished")).toBe(true);
      expect(markCalls()).toBeGreaterThan(0);
    });
    const before = markCalls();
    handlers.get("ocr-progress")?.({ payload: { path: "C:/docs/次の長い.pdf" } });
    handlers.get("ocr-file-finished")?.({ payload: { path: "C:/docs/次の長い.pdf" } });
    expect(markCalls()).toBe(before);
    handlers.get("ocr-file-finished")?.({ payload: { path: openPath } });
    await waitFor(() => {
      expect(markCalls()).toBe(before + 1);
    });
    expect(vi.mocked(listen).mock.calls.map((call) => call[0])).toContain("ocr-file-finished");
  });
});
