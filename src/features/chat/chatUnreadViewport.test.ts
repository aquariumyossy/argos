import { beforeEach, describe, expect, it, vi } from "vitest";

const mockInvoke = vi.fn();
const mockIsFocused = vi.fn();
const mockIsVisible = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isFocused: () => mockIsFocused(),
    isVisible: () => mockIsVisible(),
  }),
}));

import { clearChatUnreadThread, reportChatViewport } from "./chatUnreadViewport";

describe("reportChatViewport", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
    mockIsFocused.mockResolvedValue(true);
    mockIsVisible.mockResolvedValue(true);
  });

  it("reports an engaged viewport with the active thread", async () => {
    await reportChatViewport("thread-a");
    expect(mockInvoke).toHaveBeenCalledWith("chat_report_viewport", {
      focused: true,
      threadId: "thread-a",
    });
  });

  it("marks the viewport unfocused when the chat window is hidden", async () => {
    mockIsVisible.mockResolvedValue(false);
    await reportChatViewport("thread-a");
    expect(mockInvoke).toHaveBeenCalledWith("chat_report_viewport", {
      focused: false,
      threadId: "thread-a",
    });
  });
});

describe("clearChatUnreadThread", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  it("clears unread for the selected thread", async () => {
    await clearChatUnreadThread("thread-b");
    expect(mockInvoke).toHaveBeenCalledWith("chat_clear_unread_thread", {
      threadId: "thread-b",
    });
  });
});