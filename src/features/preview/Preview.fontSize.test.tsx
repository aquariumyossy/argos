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
});
