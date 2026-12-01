import { act, cleanup, render, waitFor } from "@testing-library/react";
import notesCss from "./notes.css?raw";
import { afterEach, describe, expect, it, vi } from "vitest";
import Notes from "./Notes";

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
    onFocusChanged: async () => () => {},
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: vi.fn(),
}));

const note = {
  id: "n1",
  title: "事件",
  memo: "本文です",
  viewMode: "grid",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

describe("notes font size", () => {
  let fontSize = 20;

  afterEach(() => {
    cleanup();
    listeners.clear();
    mockInvoke.mockReset();
    document.documentElement.style.fontSize = "";
  });

  it("applies the setting to the note window and updates when settings are saved", async () => {
    expect(notesCss).not.toMatch(/font-size:\s*\d+px/);
    expect(notesCss).toContain("font-size: 0.88rem");

    fontSize = 20;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return { fontSize };
      if (cmd === "list_notes") return [note];
      if (cmd === "get_active_note") return note;
      if (cmd === "list_note_items") return [];
      if (cmd === "list_note_versions") return { versions: [], aiUpdatedAt: null };
      return null;
    });

    render(<Notes />);
    const root = () => document.querySelector(".notes") as HTMLElement;
    const memo = () => document.querySelector(".notes-memo-preview") as HTMLElement;
    const title = () => document.querySelector(".notes-sidebar-head h1") as HTMLElement;

    await waitFor(() => {
      expect(root().style.fontSize).toBe("20px");
      expect(document.documentElement.style.fontSize).toBe("20px");
      expect(memo()).toBeTruthy();
    });
    await waitFor(() => {
      expect(parseFloat(getComputedStyle(memo()).fontSize)).toBeCloseTo(17.6, 1);
      expect(parseFloat(getComputedStyle(title()).fontSize)).toBeCloseTo(21, 1);
    });

    fontSize = 16;
    await act(async () => {
      listeners.get("settings-updated")?.();
    });
    await waitFor(() => {
      expect(root().style.fontSize).toBe("16px");
      expect(parseFloat(getComputedStyle(memo()).fontSize)).toBeCloseTo(14.08, 1);
    });

    fontSize = 99;
    await act(async () => {
      listeners.get("settings-updated")?.();
    });
    await waitFor(() => {
      expect(document.documentElement.style.fontSize).toBe("24px");
      expect(root().style.fontSize).toBe("24px");
    });
  });
});