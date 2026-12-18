import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  TIMELINE_CLAMP_LINES,
  TIMELINE_HIGHLIGHT_MS,
  cleanTimelineText,
  findUserMessageArticle,
  jumpToTimelineMessage,
  scrollTimelineTarget,
  timelineEntries,
  truncateTimelineText,
  useTimelineHighlight,
} from "./chatTimeline";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  vi.useRealTimers();
});

describe("timeline entries", () => {
  it("orders user prompts oldest first and skips other roles", () => {
    const entries = timelineEntries([
      { id: "u-new", role: "user", content: "新しい質問", createdAt: 5 },
      { id: "assistant", role: "assistant", content: "回答", createdAt: 2 },
      { id: "u-old", role: "user", content: "古い質問", createdAt: 1 },
      { id: "tool", role: "tool", content: "検索", createdAt: 3 },
      { id: "same-early", role: "user", content: "同時刻の前", createdAt: 4 },
      { id: "same-late", role: "user", content: "同時刻の後", createdAt: 4 },
      {
        id: "u-held",
        role: "user",
        content: "まだ入っていない",
        createdAt: 9,
        kind: "unapplied",
      },
      { id: "u-other", role: "user", content: "普通の質問", createdAt: 8, kind: "retried" },
    ]);
    expect(entries.map((entry) => entry.id)).toEqual([
      "u-old",
      "same-early",
      "same-late",
      "u-new",
      "u-other",
      "u-held",
    ]);
    expect(entries.find((entry) => entry.id === "u-held")?.unapplied).toBe(true);
    expect(entries.find((entry) => entry.id === "u-old")?.unapplied).toBe(false);
    expect(entries.find((entry) => entry.id === "u-other")?.unapplied).toBe(false);
  });

  it("cleans whitespace, keeps line breaks, and caps the node at two lines", () => {
    expect(cleanTimelineText("  契約   の\r\n\r\n  確認  ")).toBe("契約 の\n確認");
    expect(cleanTimelineText("一行目\n\n\n二行目")).toBe("一行目\n二行目");
    const longLine = "あ".repeat(80);
    expect(truncateTimelineText(longLine)).toBe(longLine);
    expect(truncateTimelineText("一\n二")).toBe("一\n二");
    expect(truncateTimelineText("一\n二\n三\n四")).toBe("一\n二");
    expect(TIMELINE_CLAMP_LINES).toBe(2);

    const [entry] = timelineEntries([
      {
        id: "u",
        role: "user",
        content: "  新しい   質問  \n\n続き\nさらに",
        createdAt: 1,
      },
    ]);
    expect(entry?.text).toBe("新しい 質問\n続き");
    expect(entry?.full).toBe("新しい 質問\n続き\nさらに");
  });
});

describe("timeline jump", () => {
  it("matches the attribute value and ignores selector characters", () => {
    const root = document.createElement("div");
    const tricky = document.createElement("article");
    tricky.className = "chat-msg user";
    tricky.setAttribute("data-message-id", 'a"], article.chat-msg');
    tricky.textContent = "対象";
    const safe = document.createElement("article");
    safe.className = "chat-msg user";
    safe.setAttribute("data-message-id", "safe");
    safe.textContent = "別";
    const assistant = document.createElement("article");
    assistant.className = "chat-msg assistant";
    assistant.setAttribute("data-message-id", "safe");
    assistant.textContent = "回答";
    root.append(tricky, safe, assistant);
    expect(findUserMessageArticle(root, "safe")).toBe(safe);
    expect(findUserMessageArticle(root, 'a"], article.chat-msg')).toBe(tricky);
    expect(findUserMessageArticle(root, "missing")).toBeNull();
    expect(findUserMessageArticle(null, "safe")).toBeNull();
  });

  it("pauses before scrolling, then highlights, and skips a missing scrollIntoView", () => {
    const root = document.createElement("div");
    const article = document.createElement("article");
    article.className = "chat-msg user";
    article.setAttribute("data-message-id", "u1");
    const order: string[] = [];
    article.scrollIntoView = () => {
      order.push("scroll");
    };
    const bare = document.createElement("article");
    bare.className = "chat-msg user";
    bare.setAttribute("data-message-id", "u2");
    Object.defineProperty(bare, "scrollIntoView", { configurable: true, value: undefined });
    root.append(article, bare);

    const found = jumpToTimelineMessage({
      root,
      messageId: "u1",
      pauseFollow: () => order.push("pause"),
      highlight: () => order.push("highlight"),
    });
    expect(found).toBe(article);
    expect(order).toEqual(["pause", "scroll", "highlight"]);

    const highlight = vi.fn();
    expect(() =>
      jumpToTimelineMessage({
        root,
        messageId: "u2",
        pauseFollow: () => order.push("pause-bare"),
        highlight,
      }),
    ).not.toThrow();
    expect(highlight).toHaveBeenCalledWith("u2");
    expect(order[order.length - 1]).toBe("pause-bare");

    const pauseMissing = vi.fn();
    expect(
      jumpToTimelineMessage({
        root,
        messageId: "missing",
        pauseFollow: pauseMissing,
        highlight: vi.fn(),
      }),
    ).toBeNull();
    expect(pauseMissing).not.toHaveBeenCalled();

    const scroll = vi.fn();
    article.scrollIntoView = scroll;
    scrollTimelineTarget(article);
    expect(scroll).toHaveBeenCalledWith({ block: "center" });
    Object.defineProperty(article, "scrollIntoView", { configurable: true, value: undefined });
    expect(() => scrollTimelineTarget(article)).not.toThrow();
  });

  it("clears the highlight timer on a repeat and on unmount", () => {
    vi.useFakeTimers();
    const { result, unmount } = renderHook(() => useTimelineHighlight());
    act(() => result.current.flash("a"));
    expect(result.current.hitId).toBe("a");
    act(() => {
      vi.advanceTimersByTime(TIMELINE_HIGHLIGHT_MS - 1);
    });
    expect(result.current.hitId).toBe("a");
    act(() => result.current.flash("b"));
    act(() => {
      vi.advanceTimersByTime(TIMELINE_HIGHLIGHT_MS - 1);
    });
    expect(result.current.hitId).toBe("b");
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(result.current.hitId).toBeNull();

    act(() => result.current.flash("c"));
    expect(result.current.hitId).toBe("c");
    unmount();
    act(() => {
      vi.advanceTimersByTime(TIMELINE_HIGHLIGHT_MS);
    });
  });
});
