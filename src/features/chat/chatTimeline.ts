import { useCallback, useEffect, useRef, useState } from "react";
import { UNAPPLIED_INSTRUCTION_KIND } from "./chatLive";

export const TIMELINE_PANE_TITLE = "タイムライン";
export const TIMELINE_EMPTY_LABEL = "質問はまだありません";
/** Visual cap for a timeline node. CSS line-clamp uses the same count. */
export const TIMELINE_CLAMP_LINES = 2;
export const TIMELINE_HIGHLIGHT_CLASS = "chat-msg-timeline-hit";
export const TIMELINE_HIGHLIGHT_MS = 1500;

export type TimelineSource = {
  id: string;
  role: string;
  content: string;
  createdAt?: number;
  kind?: string;
};

export type TimelineEntry = {
  id: string;
  /** Cleaned text, at most two lines, shown on the node. */
  text: string;
  /** Cleaned text before the line cap, used when the node is shortened. */
  full: string;
  unapplied: boolean;
};

/** Collapse noisy spaces and blank lines. Single line breaks stay. */
export function cleanTimelineText(content: string): string {
  return content
    .replace(/\r\n/g, "\n")
    .replace(/\r/g, "\n")
    .split("\n")
    .map((line) => line.replace(/[ \t\u00a0\u3000]+/g, " ").trim())
    .join("\n")
    .replace(/\n{2,}/g, "\n")
    .trim();
}

/** Keep the first lines. A long single line is left for the CSS clamp. */
export function truncateTimelineText(
  text: string,
  maxLines = TIMELINE_CLAMP_LINES,
): string {
  if (!text) return "";
  const lines = text.split("\n");
  if (lines.length <= maxLines) return text;
  return lines.slice(0, maxLines).join("\n");
}

/**
 * User prompts, oldest first. Equal timestamps keep transcript order.
 * Assistant and tool rows are left out.
 */
export function timelineEntries(messages: readonly TimelineSource[]): TimelineEntry[] {
  const users = messages
    .map((message, index) => ({ message, index }))
    .filter(({ message }) => message.role === "user");
  users.sort((a, b) => {
    const at = a.message.createdAt ?? 0;
    const bt = b.message.createdAt ?? 0;
    if (at !== bt) return at - bt;
    return a.index - b.index;
  });
  return users.map(({ message }) => {
    const full = cleanTimelineText(message.content);
    return {
      id: message.id,
      text: truncateTimelineText(full),
      full,
      unapplied: message.kind === UNAPPLIED_INSTRUCTION_KIND,
    };
  });
}

/**
 * Match a saved user article by comparing the attribute.
 * Putting the id into a selector would let a quote or bracket change the query.
 */
export function findUserMessageArticle(
  root: ParentNode | null,
  messageId: string,
): HTMLElement | null {
  if (!root || !messageId) return null;
  const nodes = root.querySelectorAll("article.chat-msg.user[data-message-id]");
  for (const node of nodes) {
    if (!(node instanceof HTMLElement)) continue;
    if (node.getAttribute("data-message-id") === messageId) return node;
  }
  return null;
}

/** jsdom often has no scrollIntoView. Skip the call instead of throwing. */
export function scrollTimelineTarget(target: HTMLElement): void {
  const scroll = target.scrollIntoView;
  if (typeof scroll !== "function") return;
  scroll.call(target, { block: "center" });
}

/**
 * Find the article first. A missing row leaves follow alone. When it is
 * there, pause bottom-pinning before scrolling so later layout does not
 * pull the log back down.
 */
export function jumpToTimelineMessage(options: {
  root: ParentNode | null;
  messageId: string;
  pauseFollow: () => void;
  highlight: (messageId: string) => void;
}): HTMLElement | null {
  const target = findUserMessageArticle(options.root, options.messageId);
  if (!target) return null;
  options.pauseFollow();
  scrollTimelineTarget(target);
  options.highlight(options.messageId);
  return target;
}

/** Brief highlight on the jumped message. A repeat or unmount drops the timer. */
export function useTimelineHighlight(): {
  hitId: string | null;
  flash: (messageId: string) => void;
} {
  const [hitId, setHitId] = useState<string | null>(null);
  const timerRef = useRef<number | null>(null);
  const tokenRef = useRef(0);

  const clearTimer = useCallback(() => {
    tokenRef.current += 1;
    if (timerRef.current != null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }, []);

  useEffect(() => clearTimer, [clearTimer]);

  const flash = useCallback(
    (messageId: string) => {
      clearTimer();
      const token = ++tokenRef.current;
      setHitId(messageId);
      timerRef.current = window.setTimeout(() => {
        if (tokenRef.current !== token) return;
        timerRef.current = null;
        setHitId((current) => (current === messageId ? null : current));
      }, TIMELINE_HIGHLIGHT_MS);
    },
    [clearTimer],
  );

  return { hitId, flash };
}
