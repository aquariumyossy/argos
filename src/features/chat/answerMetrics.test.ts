import { describe, expect, it } from "vitest";
import {
  answerMetricsLabel,
  averageTokPerSec,
  formatAnswerMetrics,
  formatElapsedJa,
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
