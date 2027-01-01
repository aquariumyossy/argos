/**
 * No streamed token or tool event for this long, while a reply is in flight,
 * counts as a stall. Local models can pause between rounds; 30 seconds is long
 * enough to skip a normal tool gap and short enough to notice a hung request.
 */
export const CHAT_STALL_MS = 30_000;

export const CHAT_STALL_LABEL = "応答が止まっているようです";

export function isChatStalled(input: {
  inFlight: boolean;
  lastProgressAt: number;
  now: number;
  thresholdMs?: number;
}): boolean {
  if (!input.inFlight) return false;
  const threshold = input.thresholdMs ?? CHAT_STALL_MS;
  return input.now - input.lastProgressAt >= threshold;
}
