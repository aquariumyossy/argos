import { describe, expect, it } from "vitest";
import {
  answerMetricsLabel,
  averageTokPerSec,
  formatAnswerMetrics,
  formatElapsedJa,
  tokPerSecDurationMs,
} from "./answerMetrics";

describe("formatAnswerMetrics", () => {
  it("shows seconds only under one minute", () => {
    expect(formatElapsedJa(12_000)).toBe("12秒");
    expect(formatAnswerMetrics(12_000, 660, false)).toBe("12秒 ・ 55.0 tok/s");
  });

  it("shows minutes and seconds from one minute up", () => {
    expect(formatElapsedJa(83_000)).toBe("1分23秒");
    expect(formatAnswerMetrics(83_000, 3527.5, false)).toBe("1分23秒 ・ 42.5 tok/s");
  });

  it("prefixes estimated TPS with 約", () => {
    expect(formatAnswerMetrics(83_000, 3527.5, true)).toBe("1分23秒 ・ 約42.5 tok/s");
  });

  it("hides the footer when elapsed time or tokens are missing", () => {
    expect(formatAnswerMetrics(0, 10, false)).toBe("");
    expect(formatAnswerMetrics(1000, 0, true)).toBe("");
    expect(averageTokPerSec(10, 0)).toBeNull();
  });

  it("keeps wall-clock time on the left and uses decode time for tok/s", () => {
    expect(formatAnswerMetrics(14_000, 128, false, 4_000)).toBe("14秒 ・ 32.0 tok/s");
    expect(tokPerSecDurationMs(14_000, 4_000)).toBe(4_000);
  });

  it("falls back to elapsed_ms when decode_ms is missing", () => {
    expect(formatAnswerMetrics(12_000, 660, false, null)).toBe("12秒 ・ 55.0 tok/s");
    expect(formatAnswerMetrics(12_000, 660, false, 0)).toBe("12秒 ・ 55.0 tok/s");
    expect(tokPerSecDurationMs(12_000, undefined)).toBe(12_000);
  });
});

describe("answerMetricsLabel", () => {
  const answer = {
    role: "assistant",
    elapsedMs: 12_000,
    generatedTokens: 660,
    tokensEstimated: false,
  };

  it("shows actual and estimated footers on a finished answer", () => {
    expect(answerMetricsLabel(answer)).toBe("12秒 ・ 55.0 tok/s");
    expect(answerMetricsLabel({ ...answer, tokensEstimated: true })).toBe(
      "12秒 ・ 約55.0 tok/s",
    );
  });

  it("uses decodeMs when the saved row has it", () => {
    expect(
      answerMetricsLabel({
        ...answer,
        elapsedMs: 14_000,
        generatedTokens: 128,
        decodeMs: 4_000,
      }),
    ).toBe("14秒 ・ 32.0 tok/s");
  });

  it("hides the footer while streaming, on notices, and on legacy rows", () => {
    expect(answerMetricsLabel(answer, true)).toBe("");
    expect(answerMetricsLabel({ ...answer, kind: "notice" })).toBe("");
    expect(answerMetricsLabel({ ...answer, kind: "quick" })).toBe("");
    expect(answerMetricsLabel({ role: "assistant" })).toBe("");
    expect(answerMetricsLabel({ role: "user", elapsedMs: 12_000, generatedTokens: 660 })).toBe(
      "",
    );
  });
});
