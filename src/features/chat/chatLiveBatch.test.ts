import { afterEach, describe, expect, it, vi } from "vitest";
import {
  createLiveStreamBatcher,
  LIVE_STREAM_FLUSH_MS,
  liveStreamPhase,
} from "./chatLiveBatch";

afterEach(() => {
  vi.useRealTimers();
});

describe("live stream batching", () => {
  it("publishes the first chunk of a stream immediately", () => {
    vi.useFakeTimers();
    const publish = vi.fn();
    const batcher = createLiveStreamBatcher({ publish });
    batcher.onDelta("content");
    expect(publish).toHaveBeenCalledTimes(1);
    batcher.dispose();
  });

  it("coalesces later chunks in the same phase until the flush window", () => {
    vi.useFakeTimers();
    const publish = vi.fn();
    const batcher = createLiveStreamBatcher({ publish, flushMs: LIVE_STREAM_FLUSH_MS });
    batcher.onDelta("content");
    batcher.onDelta("content");
    batcher.onDelta("content");
    expect(publish).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(LIVE_STREAM_FLUSH_MS - 1);
    expect(publish).toHaveBeenCalledTimes(1);
    vi.advanceTimersByTime(1);
    expect(publish).toHaveBeenCalledTimes(2);
    batcher.dispose();
  });

  it("publishes immediately when thinking turns into content", () => {
    vi.useFakeTimers();
    const publish = vi.fn();
    const batcher = createLiveStreamBatcher({ publish });
    batcher.onDelta("reasoning");
    batcher.onDelta("reasoning");
    expect(publish).toHaveBeenCalledTimes(1);
    batcher.onDelta("content");
    expect(publish).toHaveBeenCalledTimes(2);
    batcher.onDelta("content");
    expect(publish).toHaveBeenCalledTimes(2);
    vi.advanceTimersByTime(LIVE_STREAM_FLUSH_MS);
    expect(publish).toHaveBeenCalledTimes(3);
    batcher.dispose();
  });

  it("flushes buffered text before a tool-call transition", () => {
    vi.useFakeTimers();
    const seen: string[] = [];
    let text = "";
    const batcher = createLiveStreamBatcher({
      publish: () => {
        seen.push(text);
      },
    });
    text = "考え";
    batcher.onDelta("reasoning");
    text = "考え中";
    batcher.onDelta("reasoning");
    expect(seen).toEqual(["考え"]);
    text = "search_index…";
    batcher.onDelta("tool");
    expect(seen).toEqual(["考え", "search_index…"]);
    vi.advanceTimersByTime(LIVE_STREAM_FLUSH_MS);
    expect(seen).toEqual(["考え", "search_index…"]);
    batcher.dispose();
  });

  it("flushes on completion, cancel, and cleanup without dropping text", () => {
    vi.useFakeTimers();
    let published = "";
    let live = "";
    const batcher = createLiveStreamBatcher({
      publish: () => {
        published = live;
      },
    });
    live = "途中";
    batcher.onDelta("content");
    live = "途中の答え";
    batcher.onDelta("content");
    expect(published).toBe("途中");
    batcher.flush();
    expect(published).toBe("途中の答え");

    live = "途中の答えと続き";
    batcher.onDelta("content");
    batcher.flush();
    expect(published).toBe("途中の答えと続き");

    live = "捨てない";
    batcher.onDelta("content");
    batcher.dispose();
    vi.advanceTimersByTime(LIVE_STREAM_FLUSH_MS * 2);
    expect(published).toBe("途中の答えと続き");
  });

  it("classifies stream phases", () => {
    expect(liveStreamPhase("reasoning")).toBe("thinking");
    expect(liveStreamPhase("content")).toBe("content");
    expect(liveStreamPhase(undefined)).toBe("content");
    expect(liveStreamPhase("quick")).toBe("quick");
    expect(liveStreamPhase("tool")).toBeNull();
    expect(liveStreamPhase("reset")).toBeNull();
  });
});
