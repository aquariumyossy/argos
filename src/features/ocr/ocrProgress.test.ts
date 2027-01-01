import { describe, expect, it } from "vitest";
import { ocrProgressLabel, ocrProgressVisible } from "./ocrProgress";

describe("ocrProgressVisible", () => {
  it("shows progress only while OCR still has work", () => {
    expect(ocrProgressVisible({ current: 2, total: 5, paused: false })).toBe(true);
    expect(ocrProgressVisible({ current: 5, total: 5, paused: true })).toBe(true);
  });

  it("hides when OCR is idle or finished", () => {
    expect(ocrProgressVisible(null)).toBe(false);
    expect(ocrProgressVisible({ current: 0, total: 0, paused: false })).toBe(false);
    expect(ocrProgressVisible({ current: 5, total: 5, paused: false })).toBe(false);
  });
});

describe("ocrProgressLabel", () => {
  it("names the counts and a pause", () => {
    expect(ocrProgressLabel({ current: 2, total: 5, paused: false })).toBe("OCR中 2/5");
    expect(ocrProgressLabel({ current: 2, total: 5, paused: true })).toBe(
      "OCR中 2/5（一時停止）",
    );
  });
});
