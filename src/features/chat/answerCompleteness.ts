/** Kind stored on an assistant row after the one completeness retry. */
export const ANSWER_KIND_RETRIED = "retried";
export const ANSWER_KIND_CONTINUED = "continued";
export const ANSWER_KIND_INCOMPLETE = "incomplete";
/** Partial text kept after the user stopped generation. */
export const ANSWER_KIND_STOPPED = "stopped";
/** Partial text kept after generation failed mid-stream. */
export const ANSWER_KIND_INTERRUPTED = "interrupted";

/** Small label for a retried or partial answer. Empty when this row needs none. */
export function answerCompletenessLabel(kind: string | undefined): string {
  if (kind === ANSWER_KIND_INCOMPLETE) return "不完全な可能性";
  if (kind === ANSWER_KIND_CONTINUED) return "途中で切れた回答の続きを補いました";
  if (kind === ANSWER_KIND_RETRIED) return "結論を本文に書き直しました";
  if (kind === ANSWER_KIND_STOPPED) return "途中で停止";
  if (kind === ANSWER_KIND_INTERRUPTED) return "途中で中断";
  return "";
}

export function isPartialAssistantKind(kind: string | undefined): boolean {
  return kind === ANSWER_KIND_STOPPED || kind === ANSWER_KIND_INTERRUPTED;
}
