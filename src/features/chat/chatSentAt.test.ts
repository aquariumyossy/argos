import { describe, expect, it } from "vitest";
import { chatSentAtIso, formatChatSentAt } from "./chatSentAt";

describe("chat sent-at clock", () => {
  it("shows local month, day, and time without padding the date", () => {
    const afternoon = new Date(2026, 11, 10, 13, 16, 45);
    const unix = Math.floor(afternoon.getTime() / 1000);
    expect(formatChatSentAt(unix)).toBe("12/10 13:16");
    expect(chatSentAtIso(unix)).toBe(afternoon.toISOString());

    const morning = new Date(2026, 0, 5, 9, 3, 8);
    expect(formatChatSentAt(Math.floor(morning.getTime() / 1000))).toBe("1/5 09:03");
  });

  it("returns empty for missing or invalid timestamps", () => {
    expect(formatChatSentAt(undefined)).toBe("");
    expect(formatChatSentAt(null)).toBe("");
    expect(formatChatSentAt(0)).toBe("");
    expect(formatChatSentAt(-1)).toBe("");
    expect(formatChatSentAt(Number.NaN)).toBe("");
    expect(formatChatSentAt("not-a-time")).toBe("");
    expect(chatSentAtIso(Number.NaN)).toBe("");
    expect(formatChatSentAt(1)).not.toBe("Invalid Date");
  });
});
