import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { PdfPages } from "./PdfPages";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

let releaseA: ((page: { mime: string; dataUrl: string }) => void) | null = null;

function invokedPath(args: unknown): string {
  if (!args || typeof args !== "object" || Array.isArray(args)) return "";
  const path = (args as { path?: unknown }).path;
  return typeof path === "string" ? path : "";
}

function Harness({ path }: { path: string }) {
  const scrollRef = useRef<HTMLDivElement>(null);
  return (
    <div ref={scrollRef} style={{ height: 400, overflow: "auto" }}>
      <PdfPages path={path} scrollRef={scrollRef} onError={() => {}} />
    </div>
  );
}

beforeEach(() => {
  releaseA = null;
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
    if (cmd === "pdf_preview_info") {
      return { pageCount: 1, pages: [{ width: 200, height: 280 }] };
    }
    if (cmd === "pdf_preview_close") return null;
    if (cmd === "pdf_preview_page") {
      const path = invokedPath(args);
      if (path.endsWith("A.pdf")) {
        return new Promise<{ mime: string; dataUrl: string }>((resolve) => {
          releaseA = resolve;
        });
      }
      return { mime: "image/jpeg", dataUrl: "data:image/jpeg;base64,Qg==" };
    }
    return null;
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("PdfPages path changes", () => {
  it("requests the new pdf while the previous page is still pending", async () => {
    const { rerender } = render(<Harness path="C:/docs/A.pdf" />);
    await waitFor(() => {
      expect(vi.mocked(invoke).mock.calls.some(
        (call) => call[0] === "pdf_preview_page" && invokedPath(call[1]).endsWith("A.pdf"),
      )).toBe(true);
    });

    rerender(<Harness path="C:/docs/B.pdf" />);
    const image = await screen.findByRole("img", { name: "1ページ" });
    expect(image.getAttribute("src")).toBe("data:image/jpeg;base64,Qg==");
    expect(
      vi.mocked(invoke).mock.calls.filter(
        (call) => call[0] === "pdf_preview_page" && invokedPath(call[1]).endsWith("B.pdf"),
      ).length,
    ).toBeGreaterThan(0);

    releaseA?.({ mime: "image/jpeg", dataUrl: "data:image/jpeg;base64,QQ==" });
    await waitFor(() => {
      expect(screen.getByRole("img", { name: "1ページ" }).getAttribute("src")).toBe(
        "data:image/jpeg;base64,Qg==",
      );
    });
  });
});
