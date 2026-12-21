/** Coalesce rapid stream chunks after the first paint of each phase. */
export const LIVE_STREAM_FLUSH_MS = 75;

export type LiveStreamPhase = "thinking" | "content" | "quick";

export type LiveStreamBatcher = {
  onDelta: (kind?: string) => void;
  flush: () => void;
  reset: () => void;
  dispose: () => void;
};

export function liveStreamPhase(kind?: string): LiveStreamPhase | null {
  const value = kind ?? "content";
  if (value === "reasoning") return "thinking";
  if (value === "quick") return "quick";
  if (value === "content" || value === "") return "content";
  return null;
}

/**
 * First chunk of a stream, and the first chunk after thinking/content switches,
 * is published immediately. Later chunks in the same phase wait for the timer.
 * Tool, reset, status, and steer events flush at once.
 */
export function createLiveStreamBatcher(options: {
  publish: () => void;
  flushMs?: number;
  schedule?: (fn: () => void, ms: number) => ReturnType<typeof setTimeout>;
  cancel?: (id: ReturnType<typeof setTimeout>) => void;
}): LiveStreamBatcher {
  const flushMs = options.flushMs ?? LIVE_STREAM_FLUSH_MS;
  const schedule = options.schedule ?? ((fn, ms) => setTimeout(fn, ms));
  const cancel = options.cancel ?? ((id) => clearTimeout(id));
  let timer: ReturnType<typeof setTimeout> | null = null;
  let phase: LiveStreamPhase | null = null;
  let disposed = false;

  const clearTimer = () => {
    if (timer == null) return;
    cancel(timer);
    timer = null;
  };

  const publishNow = () => {
    clearTimer();
    if (!disposed) options.publish();
  };

  return {
    onDelta(kind) {
      if (disposed) return;
      const next = liveStreamPhase(kind);
      if (next == null || phase !== next) {
        phase = next;
        publishNow();
        return;
      }
      if (timer != null) return;
      timer = schedule(() => {
        timer = null;
        if (!disposed) options.publish();
      }, flushMs);
    },
    flush() {
      if (disposed) return;
      publishNow();
    },
    reset() {
      clearTimer();
      phase = null;
    },
    dispose() {
      disposed = true;
      clearTimer();
      phase = null;
    },
  };
}
