import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import OcrProgressHint from "./OcrProgressHint";

type Handler = (event: { payload: unknown }) => void;

const { mockInvoke, listeners } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, Handler>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: Handler) => {
    listeners.set(name, cb);
    return () => {
      if (listeners.get(name) === cb) listeners.delete(name);
    };
  },
}));

beforeEach(() => {
  mockInvoke.mockReset();
});

afterEach(() => {
  cleanup();
  listeners.clear();
});

describe("OcrProgressHint", () => {
  it("shows nothing when OCR is idle", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") return { current: 4, total: 4, paused: false };
      return null;
    });
    render(<OcrProgressHint />);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("ocr_status");
    });
    expect(screen.queryByRole("button", { name: /OCR中/ })).toBeNull();
  });

  it("shows quiet progress while OCR is running and opens folder settings", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") return { current: 2, total: 5, paused: false };
      return null;
    });
    render(<OcrProgressHint />);
    const button = await screen.findByRole("button", { name: "OCR中 2/5。フォルダ設定を開く" });
    fireEvent.click(button);
    expect(mockInvoke).toHaveBeenCalledWith("show_settings_window", { tab: "folders" });
  });

  it("re-reads ocr_status on progress events and on refresh", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") return { current: 0, total: 0, paused: false };
      return null;
    });
    render(<OcrProgressHint />);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("ocr_status");
    });
    const callsAfterMount = mockInvoke.mock.calls.filter((call) => call[0] === "ocr_status").length;
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") return { current: 3, total: 12, paused: false, holdMessage: "" };
      return null;
    });
    listeners.get("ocr-progress")?.({
      payload: { current: 3, total: 12, paused: false, running: true, path: "a.pdf" },
    });
    expect(await screen.findByRole("button", { name: "OCR中 3/12。フォルダ設定を開く" })).toBeTruthy();
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "ocr_status")).toHaveLength(
      callsAfterMount + 1,
    );
    listeners.get("ocr-progress")?.({ payload: { refresh: true } });
    await waitFor(() => {
      expect(mockInvoke.mock.calls.filter((call) => call[0] === "ocr_status").length).toBe(
        callsAfterMount + 2,
      );
    });
  });

  it("hides the hint when OCR stops running because of a hold", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") {
        return { current: 0, total: 12, paused: false, holdMessage: "" };
      }
      return null;
    });
    render(<OcrProgressHint />);
    expect(await screen.findByRole("button", { name: "OCR中 0/12。フォルダ設定を開く" })).toBeTruthy();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") {
        return { current: 0, total: 12, paused: false, holdMessage: "文字認識を使えません" };
      }
      return null;
    });
    listeners.get("ocr-progress")?.({
      payload: { current: 0, total: 12, paused: false, running: false, path: "" },
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /OCR中/ })).toBeNull();
    });
  });

  it("shows the hint again after a hold clears and OCR starts running", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") {
        return { current: 0, total: 12, paused: false, holdMessage: "文字認識を使えません" };
      }
      return null;
    });
    render(<OcrProgressHint />);
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("ocr_status");
    });
    expect(screen.queryByRole("button", { name: /OCR中/ })).toBeNull();
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "ocr_status") {
        return { current: 1, total: 12, paused: false, holdMessage: "" };
      }
      return null;
    });
    listeners.get("ocr-progress")?.({
      payload: { current: 1, total: 12, paused: false, running: true, path: "a.pdf" },
    });
    expect(await screen.findByRole("button", { name: "OCR中 1/12。フォルダ設定を開く" })).toBeTruthy();
  });
});
