import { describe, expect, it } from "vitest";
import { chatUnreadAriaLabel, chatUnreadBadgeLabel } from "./chatUnreadBadge";

describe("chatUnreadBadgeLabel", () => {
  it("formats counts like the routine badge", () => {
    expect(chatUnreadBadgeLabel(0)).toBe("");
    expect(chatUnreadBadgeLabel(1)).toBe("1");
    expect(chatUnreadBadgeLabel(9)).toBe("9");
    expect(chatUnreadBadgeLabel(10)).toBe("9+");
  });
});

describe("chatUnreadAriaLabel", () => {
  it("uses Japanese labels for the chat nav button", () => {
    expect(chatUnreadAriaLabel(0)).toBe("チャット");
    expect(chatUnreadAriaLabel(3)).toBe("チャット（未読 3）");
    expect(chatUnreadAriaLabel(12)).toBe("チャット（未読 9+）");
  });
});