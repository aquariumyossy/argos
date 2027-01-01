import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import OcrProgressHint from "./OcrProgressHint";

const { mockInvoke } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async () => () => {},
}));

beforeEach(() => {
  mockInvoke.mockReset();
});

afterEach(() => {
  cleanup();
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
});
