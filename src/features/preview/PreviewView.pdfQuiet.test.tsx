import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import PreviewView from "./PreviewView";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(),
  listen: vi.fn(async () => () => {}),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    setTitle: async () => {},
  }),
}));

const originalUserAgent = navigator.userAgent;
const originalScrollIntoView = Element.prototype.scrollIntoView;

function invokedIndex(args: unknown): number | null {
  if (!args || typeof args !== "object" || Array.isArray(args)) return null;
  const index = (args as { index?: unknown }).index;
  return typeof index === "number" ? index : null;
}

function setUserAgent(value: string) {
  Object.defineProperty(navigator, "userAgent", {
    value,
    configurable: true,
  });
}

beforeEach(() => {
  setUserAgent("Windows");
  Element.prototype.scrollIntoView = () => {};
  class ImmediateObserver {
    private cb: IntersectionObserverCallback;
    constructor(cb: IntersectionObserverCallback) {
      this.cb = cb;
    }
    observe(target: Element) {
      this.cb(
        [
          {
            target,
            isIntersecting: true,
            intersectionRatio: 1,
            boundingClientRect: target.getBoundingClientRect(),
            intersectionRect: target.getBoundingClientRect(),
            rootBounds: null,
            time: 0,
          } as IntersectionObserverEntry,
        ],
        this as unknown as IntersectionObserver,
      );
    }
    unobserve() {}
    disconnect() {}
    takeRecords() {
      return [];
    }
  }
  vi.stubGlobal("IntersectionObserver", ImmediateObserver);
  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    const path =
      args && typeof args === "object" && !Array.isArray(args)
        ? String((args as { path?: unknown }).path ?? "")
        : "";
    if (cmd === "get_settings") return { fontSize: 14 };
    if (cmd === "preview_file") {
      return {
        units: [
          {
            id: "u1",
            title: "文書",
            snippet: "第一条の本文。",
            path,
            score: 1,
            source: "local",
            previewText: "第一条の本文。",
            page: 1,
            unitLabel: "1ページ",
          },
          {
            id: "u2",
            title: "文書",
            snippet: "第二条の本文。",
            path,
            score: 1,
            source: "local",
            previewText: "第二条の本文。",
            page: 2,
            unitLabel: "2ページ",
          },
          {
            id: "u3",
            title: "文書",
            snippet: "第三条の本文。",
            path,
            score: 1,
            source: "local",
            previewText: "第三条の本文。",
            page: 3,
            unitLabel: "3ページ",
          },
        ],
        excerpt: false,
        matchIds: ["u1"],
      };
    }
    if (cmd === "ocr_page_marks") return [];
    if (cmd === "pdf_preview_close") return null;
    if (cmd === "pdf_preview_info") {
      return {
        pageCount: 3,
        pages: [
          { width: 200, height: 280 },
          { width: 200, height: 280 },
          { width: 200, height: 280 },
        ],
      };
    }
    if (cmd === "pdf_preview_page") {
      return { mime: "image/jpeg", dataUrl: "data:image/jpeg;base64,AA==" };
    }
    return null;
  });
});

afterEach(() => {
  setUserAgent(originalUserAgent);
  Element.prototype.scrollIntoView = originalScrollIntoView;
  cleanup();
  vi.unstubAllGlobals();
});

describe("Windows text PDF preview", () => {
  it("renders later page images after interim text without switching modes", async () => {
    render(
      <PreviewView
        target={{
          origin: "search",
          path: "C:/docs/三ページ.pdf",
          title: "三ページ",
          query: "",
        }}
      />,
    );

    expect(await screen.findByText("1 / 3")).toBeTruthy();
    expect(screen.getByRole("button", { name: "文字で表示" })).toBeTruthy();
    expect(document.querySelector(".preview-unit")).toBeNull();

    const page2 = await screen.findByRole("img", { name: "2ページ" });
    const page3 = await screen.findByRole("img", { name: "3ページ" });
    expect(page2.getAttribute("src")).toBe("data:image/jpeg;base64,AA==");
    expect(page3.getAttribute("src")).toBe("data:image/jpeg;base64,AA==");

    const requested = vi.mocked(invoke).mock.calls
      .filter((call) => call[0] === "pdf_preview_page")
      .map((call) => invokedIndex(call[1]));
    expect(requested).toEqual(expect.arrayContaining([1, 2]));
    await waitFor(() => {
      expect(screen.getByRole("img", { name: "1ページ" })).toBeTruthy();
    });
  });
});
