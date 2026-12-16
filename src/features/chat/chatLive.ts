export type LiveStep = {
  kind: "thinking" | "tool" | "aside";
  text: string;
};

export type LiveGeneration = {
  threadId: string;
  stream: string;
  thinking: string;
  toolHint: string;
  status: string;
  /** Completed rounds. The active thinking or tool stays in the fields above. */
  steps: LiveStep[];
  /** Short reply shown before search and tools. Reset of the real answer keeps it. */
  quick: string;
  /** Instructions typed while this reply is still being generated. */
  instructions: string[];
};

export type ChatDelta = {
  threadId: string;
  text: string;
  kind?: string;
};

function pushStep(steps: LiveStep[], step: LiveStep): LiveStep[] {
  return [...steps, step];
}

/**
 * Append a streamed delta only when it belongs to the generation already running.
 * A finished thinking round or tool call moves into `steps` so the screen can
 * keep just the active step. Reset drops the partial attempt and keeps steps.
 */
export function applyChatDelta(live: LiveGeneration, delta: ChatDelta): LiveGeneration {
  if (delta.threadId !== live.threadId) return live;
  const kind = delta.kind ?? "content";
  const steps = live.steps ?? [];
  if (kind === "quick-reset") {
    return { ...live, quick: "" };
  }
  if (kind === "quick") {
    return { ...live, quick: live.quick + delta.text };
  }
  if (kind === "reset") {
    return { ...live, stream: "", thinking: "", toolHint: "", status: "", steps };
  }
  if (kind === "reasoning") {
    let next = steps;
    let toolHint = live.toolHint;
    if (toolHint.trim()) {
      next = pushStep(next, { kind: "tool", text: toolHint });
      toolHint = "";
    }
    return {
      ...live,
      status: "",
      steps: next,
      toolHint,
      thinking: live.thinking + delta.text,
    };
  }
  if (kind === "tool") {
    const hint = delta.text.trim() || "インデックスを検索しています…";
    let next = steps;
    if (live.toolHint.trim() && live.toolHint !== hint) {
      next = pushStep(next, { kind: "tool", text: live.toolHint });
    }
    if (live.thinking.trim()) {
      next = pushStep(next, { kind: "thinking", text: live.thinking });
    }
    if (live.stream.trim()) {
      next = pushStep(next, { kind: "aside", text: live.stream });
    }
    return {
      ...live,
      status: "",
      steps: next,
      thinking: "",
      stream: "",
      toolHint: hint,
    };
  }
  if (kind === "status") {
    return { ...live, status: delta.text, steps };
  }
  let next = steps;
  let thinking = live.thinking;
  let toolHint = live.toolHint;
  if (toolHint.trim()) {
    next = pushStep(next, { kind: "tool", text: toolHint });
    toolHint = "";
  }
  if (thinking.trim()) {
    next = pushStep(next, { kind: "thinking", text: thinking });
    thinking = "";
  }
  return {
    ...live,
    status: "",
    steps: next,
    thinking,
    toolHint,
    stream: live.stream + delta.text,
  };
}

/** Subpixel rounding still counts as the bottom. Anything larger is scrolled up. */
export const SCROLL_BOTTOM_SLACK_PX = 2;

export function distanceFromBottom(
  scrollTop: number,
  scrollHeight: number,
  clientHeight: number,
): number {
  return scrollHeight - scrollTop - clientHeight;
}

export function isAtBottom(
  scrollTop: number,
  scrollHeight: number,
  clientHeight: number,
  slack = SCROLL_BOTTOM_SLACK_PX,
): boolean {
  return distanceFromBottom(scrollTop, scrollHeight, clientHeight) <= slack;
}

/** Ids or count. Same messages in a new array do not count. */
export function messageListKey(ids: readonly string[]): string {
  return ids.join("\0");
}

/**
 * Outside a live reply, only a real message-list change or an already-bottom
 * log may jump. A reload of the same ids must not.
 */
export function shouldFollowScrollToBottom(input: {
  live: boolean;
  listChanged: boolean;
  atBottom: boolean;
}): boolean {
  if (input.live) return true;
  return input.listChanged || input.atBottom;
}

/**
 * Stop only when scrollTop decreased and the log is no longer at the bottom.
 * Reaching the bottom resumes following in either direction, including a clamp.
 */
export function followAfterUserScroll(input: {
  follow: boolean;
  scrollTop: number;
  anchor: number;
  scrollHeight: number;
  clientHeight: number;
}): { follow: boolean; anchor: number } {
  const { scrollTop, anchor, scrollHeight, clientHeight, follow } = input;
  const atBottom = isAtBottom(scrollTop, scrollHeight, clientHeight);
  if (atBottom) return { follow: true, anchor: scrollTop };
  if (scrollTop < anchor) return { follow: false, anchor: scrollTop };
  return { follow, anchor: scrollTop };
}
