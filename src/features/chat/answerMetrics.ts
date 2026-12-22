/** Footer text for a finished assistant answer. Empty when metrics are missing. */

export type AnswerMetricsMessage = {
  role: string;
  kind?: string;
  elapsedMs?: number;
  generatedTokens?: number;
  tokensEstimated?: boolean;
  decodeMs?: number | null;
};

export function formatElapsedJa(elapsedMs: number): string {
  const secondsTotal = Math.max(1, Math.round(elapsedMs / 1000));
  if (secondsTotal < 60) return `${secondsTotal}秒`;
  return `${Math.floor(secondsTotal / 60)}分${secondsTotal % 60}秒`;
}

export function averageTokPerSec(tokens: number, elapsedMs: number): number | null {
  if (!Number.isFinite(tokens) || !Number.isFinite(elapsedMs)) return null;
  if (tokens <= 0 || elapsedMs <= 0) return null;
  const tps = tokens / (elapsedMs / 1000);
  return Number.isFinite(tps) ? tps : null;
}

/** Decode time when present; otherwise wall-clock elapsed (legacy rows). */
export function tokPerSecDurationMs(elapsedMs: number, decodeMs?: number | null): number {
  if (typeof decodeMs === "number" && Number.isFinite(decodeMs) && decodeMs > 0) {
    return decodeMs;
  }
  return elapsedMs;
}

export function formatAnswerMetrics(
  elapsedMs: number,
  tokens: number,
  estimated: boolean,
  decodeMs?: number | null,
): string {
  const tps = averageTokPerSec(tokens, tokPerSecDurationMs(elapsedMs, decodeMs));
  if (tps == null) return "";
  const prefix = estimated ? "約" : "";
  return `${formatElapsedJa(elapsedMs)} ・ ${prefix}${tps.toFixed(1)} tok/s`;
}

/** Hide the footer on notices, quick replies, streaming rows, and legacy messages. */
export function answerMetricsLabel(
  message: AnswerMetricsMessage,
  streaming = false,
): string {
  if (streaming) return "";
  if (message.role !== "assistant") return "";
  if (message.kind === "notice" || message.kind === "quick") return "";
  return formatAnswerMetrics(
    message.elapsedMs ?? 0,
    message.generatedTokens ?? 0,
    !!message.tokensEstimated,
    message.decodeMs,
  );
}
