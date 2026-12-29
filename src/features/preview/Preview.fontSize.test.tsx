import { cleanup, render, waitFor } from "@testing-library/react";
import previewCss from "./preview.css?raw";
import { afterEach, describe, expect, it, vi } from "vitest";
import PreviewView from "./PreviewView";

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
  getCurrentWindow: () => ({
    setTitle: async () => {},
  }),
}));

afterEach(() => {
  cleanup();
  mockInvoke.mockReset();
  document.documentElement.style.fontSize = "";
});

describe("preview font size", () => {
  it("uses rem for window chrome and applies the font size setting", async () => {
    expect(previewCss).not.toMatch(/font-size:\s*\d+px/);
    expect(previewCss).toMatch(/\.preview-open-app\s*\{[^}]*min-height:\s*26px/s);
    expect(previewCss).toMatch(/\.preview-open-app\s*\{[^}]*height:\s*auto/s);
    expect(previewCss).toMatch(/\.preview-open-app\s*\{[^}]*line-height:\s*1\.2/s);
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return { fontSize: 18 };
      return null;
    });
    render(<PreviewView target={null} />);
    await waitFor(() => {
      expect(document.documentElement.style.fontSize).toBe("18px");
    });
    const root = document.querySelector(".preview-window") as HTMLElement;
    expect(root.style.fontSize).toBe("18px");
  });

  it("does not flash the default size when an embedded preview mounts", async () => {
    document.documentElement.style.fontSize = "20px";
    let resolveSettings: ((value: { fontSize: number }) => void) | undefined;
    mockInvoke.mockImplementation((cmd: string) => {
      if (cmd === "get_settings") {
        return new Promise<{ fontSize: number }>((resolve) => {
          resolveSettings = resolve;
        });
      }
      return Promise.resolve(null);
    });
    render(<PreviewView embedded target={null} />);
    expect(document.documentElement.style.fontSize).toBe("20px");
    resolveSettings?.({ fontSize: 20 });
    await waitFor(() => {
      expect(document.documentElement.style.fontSize).toBe("20px");
    });
  });
});
