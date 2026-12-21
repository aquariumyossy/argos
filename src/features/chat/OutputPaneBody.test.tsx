import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { OutputPaneBody } from "./OutputPaneBody";
import "./chat.css";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

const observedRoots: Array<Element | Document | null> = [];

beforeEach(() => {
  observedRoots.length = 0;
  class RecordingObserver {
    readonly root: Element | Document | null;
    private cb: IntersectionObserverCallback;
    constructor(cb: IntersectionObserverCallback, options?: IntersectionObserverInit) {
      this.cb = cb;
      this.root = options?.root ?? null;
      observedRoots.push(this.root);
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
  vi.stubGlobal("IntersectionObserver", RecordingObserver);
  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    const name =
      args && typeof args === "object" && !Array.isArray(args)
        ? String((args as { name?: unknown }).name ?? "")
        : "";
    if (cmd === "output_pdf_preview_info") {
      if (name === "壊れ.pdf") throw new Error("PDFを開けません");
      return { pageCount: 1, pages: [{ width: 200, height: 280 }] };
    }
    if (cmd === "output_pdf_preview_page") {
      return { mime: "image/jpeg", dataUrl: "data:image/jpeg;base64,Qg==" };
    }
    return null;
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("OutputPaneBody PDF preview", () => {
  it("clears the previous PDF error when a valid file is opened", async () => {
    const { rerender } = render(
      <div className="chat-preview-body">
        <OutputPaneBody file={{ kind: "pdf", name: "壊れ.pdf" }} />
      </div>,
    );
    expect(await screen.findByText(/PDFを開けません/)).toBeTruthy();

    rerender(
      <div className="chat-preview-body">
        <OutputPaneBody file={{ kind: "pdf", name: "正常.pdf" }} />
      </div>,
    );
    await screen.findByRole("img", { name: "1ページ" });
    expect(screen.queryByText(/PDFを開けません/)).toBeNull();
  });

  it("observes PDF pages against the scrolling preview container", async () => {
    render(
      <div className="chat-preview-body">
        <OutputPaneBody file={{ kind: "pdf", name: "正常.pdf" }} />
      </div>,
    );
    await screen.findByRole("img", { name: "1ページ" });
    const scroller = document.querySelector(".chat-preview-office");
    expect(scroller).toBeTruthy();
    await waitFor(() => {
      expect(observedRoots.length).toBeGreaterThan(0);
    });
    expect(observedRoots.every((root) => root === scroller)).toBe(true);
    expect(getComputedStyle(scroller as Element).overflow).toBe("auto");
  });
});
