import { describe, expect, it } from "vitest";
import { ocrProgressLabel, ocrProgressVisible } from "./ocrProgress";

describe("ocrProgressVisible", () => {
  it("shows progress only while OCR still has work", () => {
    expect(ocrProgressVisible({ current: 2, total: 5, paused: false })).toBe(true);
    expect(ocrProgressVisible({ current: 2, total: 5, paused: false, running: true })).toBe(true);
    expect(ocrProgressVisible({ current: 5, total: 5, paused: true })).toBe(false);
    expect(ocrProgressVisible({ current: 0, total: 12, paused: false, running: false })).toBe(
      false,
    );
  });

  it("hides when OCR is idle, finished, paused, or held", () => {
    expect(ocrProgressVisible(null)).toBe(false);
    expect(ocrProgressVisible({ current: 0, total: 0, paused: false })).toBe(false);
    expect(ocrProgressVisible({ current: 5, total: 5, paused: false })).toBe(false);
    expect(ocrProgressVisible({ current: 2, total: 5, paused: true })).toBe(false);
    expect(
      ocrProgressVisible({
        current: 0,
        total: 12,
        paused: false,
        holdMessage: "文字認識を使えません",
      }),
    ).toBe(false);
  });
});

describe("ocrProgressLabel", () => {
  it("names the counts", () => {
    expect(ocrProgressLabel({ current: 2, total: 5, paused: false })).toBe("OCR中 2/5");
  });
});
