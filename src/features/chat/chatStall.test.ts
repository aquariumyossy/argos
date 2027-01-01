import { describe, expect, it } from "vitest";
import { CHAT_STALL_MS, isChatStalled } from "./chatStall";

describe("isChatStalled", () => {
  it("appears only after the threshold while a request is in flight", () => {
    expect(
      isChatStalled({ inFlight: true, lastProgressAt: 0, now: CHAT_STALL_MS - 1 }),
    ).toBe(false);
    expect(isChatStalled({ inFlight: true, lastProgressAt: 0, now: CHAT_STALL_MS })).toBe(true);
    expect(isChatStalled({ inFlight: false, lastProgressAt: 0, now: CHAT_STALL_MS })).toBe(false);
  });
});
