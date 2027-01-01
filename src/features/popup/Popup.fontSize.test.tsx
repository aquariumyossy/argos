import { act, cleanup, render, waitFor } from "@testing-library/react";
import popupCss from "./popup.css?raw";
import { afterEach, describe, expect, it, vi } from "vitest";

const { mockInvoke, listeners } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, () => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (event: string, cb: () => void) => {
    listeners.set(event, cb);
    return () => {
      listeners.delete(event);
    };
  },
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isMaximized: async () => false,
    onResized: async () => () => {},
    minimize: async () => {},
    toggleMaximize: async () => {},
    startDragging: async () => {},
    startResizeDragging: async () => {},
  }),
}));

describe("popup font size", () => {
  let fontSize = 21;

  afterEach(() => {
    cleanup();
    listeners.clear();
    mockInvoke.mockReset();
    document.documentElement.style.fontSize = "";
  });

  it("applies the setting on open and when settings are saved", async () => {
    expect(popupCss).not.toMatch(/font-size:\s*\d+px/);
    expect(popupCss).toContain("calc(16 * 1rem / 14)");
    expect(popupCss).toMatch(/\.popup-footer-action\s*\{[^}]*min-height:\s*24px/s);
    expect(popupCss).toMatch(/\.popup-settings-btn\s*\{[^}]*min-width:\s*24px/s);
    expect(popupCss).toMatch(/\.popup-settings-btn\s*\{[^}]*min-height:\s*24px/s);

    fontSize = 21;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return { fontSize, calendarEnabled: false };
      if (cmd === "list_folders" || cmd === "list_search_words") return [];
      return null;
    });

    const { default: Popup } = await import("./Popup");
    render(<Popup />);

    const popup = () => document.querySelector(".popup") as HTMLElement;
    const query = () => document.querySelector(".popup-query-input") as HTMLElement;
    await waitFor(() => {
      expect(popup().style.fontSize).toBe("21px");
      expect(document.documentElement.style.fontSize).toBe("21px");
    });
    await waitFor(() => {
      expect(parseFloat(getComputedStyle(query()).fontSize)).toBeCloseTo(24, 1);
    });

    fontSize = 14;
    await act(async () => {
      listeners.get("settings-updated")?.();
    });
    await waitFor(() => {
      expect(popup().style.fontSize).toBe("14px");
      expect(parseFloat(getComputedStyle(query()).fontSize)).toBeCloseTo(16, 1);
    });

    fontSize = 99;
    await act(async () => {
      listeners.get("settings-updated")?.();
    });
    await waitFor(() => {
      expect(popup().style.fontSize).toBe("24px");
      expect(document.documentElement.style.fontSize).toBe("24px");
    });
  });
});
