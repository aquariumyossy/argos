export type LiveStep = {
  kind: "thinking" | "tool" | "aside";
  text: string;
};

/** One instruction typed while a reply is still being generated. */
export type LiveInstruction = {
  text: string;
  /** Included in a model call at a boundary. False while it is still queued. */
  applied: boolean;
  /**
   * Answer that was on screen when this instruction was taken in.
   * Empty while it is still waiting, and empty for a later line taken in
   * at the same boundary. The following answer streams below the instruction.
   */
  answerAbove: string;
};

/** Saved on a user row when generation ended before the instruction was applied. */
export const UNAPPLIED_INSTRUCTION_KIND = "unapplied";

export const UNAPPLIED_INSTRUCTION_LABEL = "未反映";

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
  instructions: LiveInstruction[];
};

export function queueLiveInstruction(live: LiveGeneration, text: string): LiveGeneration {
  return {
    ...live,
    instructions: [...live.instructions, { text, applied: false, answerAbove: "" }],
  };
}

/** Drop the instruction just appended when the queue itself rejected it. */
export function dropLastLiveInstruction(live: LiveGeneration, text: string): LiveGeneration {
  const last = live.instructions[live.instructions.length - 1];
  if (!last || last.text !== text) return live;
  return { ...live, instructions: live.instructions.slice(0, -1) };
}

/**
 * Mark queued lines taken in, earliest first. A line that is not still waiting
 * is left alone, so a repeat of the same words does not light an older row.
 */
export function markSteersApplied(
  live: LiveGeneration,
  lines: readonly string[],
): LiveGeneration {
  if (lines.length === 0) return live;
  let cursor = 0;
  let changed = false;
  let parked = false;
  let stream = live.stream;
  const instructions = live.instructions.map((item) => ({ ...item }));
  for (const line of lines) {
    const index = instructions.findIndex(
      (item, at) => at >= cursor && !item.applied && item.text === line,
    );
    if (index < 0) continue;
    const answerAbove = parked ? "" : stream;
    parked = true;
    stream = "";
    instructions[index] = { ...instructions[index], applied: true, answerAbove };
    cursor = index + 1;
    changed = true;
  }
  if (!changed) return live;
  return { ...live, instructions, stream };
}

export type LiveTailPiece =
  | { kind: "answer"; text: string }
  | { kind: "instruction"; text: string; applied: boolean }
  | { kind: "stream"; text: string };

type TailMessage = {
  id?: string;
  role: string;
  content: string;
  kind?: string;
};

function isFreshRow(message: TailMessage, knownIds: ReadonlySet<string>): boolean {
  return !message.id || !knownIds.has(message.id);
}

/**
 * User rows saved for this generation. A batch stored as one joined message
 * covers each line in that batch. Older rows are ignored.
 */
function coveredInstructionIndexes(
  instructions: readonly LiveInstruction[],
  messages: readonly TailMessage[],
  knownIds: ReadonlySet<string>,
): Set<number> {
  const covered = new Set<number>();
  let cursor = 0;
  for (const message of messages) {
    if (message.role !== "user" || !isFreshRow(message, knownIds)) continue;
    if (cursor >= instructions.length) break;
    let best = 0;
    for (let count = 1; cursor + count <= instructions.length; count += 1) {
      const slice = instructions.slice(cursor, cursor + count);
      if (slice.some((item) => !item.applied)) break;
      if (slice.map((item) => item.text).join("\n") === message.content) best = count;
    }
    if (best === 0) continue;
    for (let offset = 0; offset < best; offset += 1) covered.add(cursor + offset);
    cursor += best;
  }
  return covered;
}

function freshAnswerContents(
  messages: readonly TailMessage[],
  knownIds: ReadonlySet<string>,
): string[] {
  return messages
    .filter(
      (message) =>
        isFreshRow(message, knownIds) &&
        message.role === "assistant" &&
        message.kind !== "notice" &&
        message.kind !== "quick",
    )
    .map((message) => message.content.trim());
}

/**
 * Pieces still shown under the saved transcript.
 * A pending instruction stays below the streaming answer.
 * Once it is taken in, that answer stays above it and later text streams below.
 * Rows already reloaded from the thread are left to the transcript, so a
 * switch away and back does not show the same instruction twice.
 */
export function planLiveTail(
  messages: readonly TailMessage[],
  knownIds: ReadonlySet<string>,
  instructions: readonly LiveInstruction[],
  stream: string,
): LiveTailPiece[] {
  const covered = coveredInstructionIndexes(instructions, messages, knownIds);
  const answers = freshAnswerContents(messages, knownIds);
  const usedAnswers = new Set<number>();
  const pieces: LiveTailPiece[] = [];
  for (let index = 0; index < instructions.length; index += 1) {
    const item = instructions[index];
    if (!item?.applied) continue;
    const above = item.answerAbove.trim();
    if (above) {
      const found = answers.findIndex(
        (text, at) => text === above && !usedAnswers.has(at),
      );
      if (found >= 0) usedAnswers.add(found);
      else pieces.push({ kind: "answer", text: item.answerAbove });
    }
    if (!covered.has(index)) {
      pieces.push({ kind: "instruction", text: item.text, applied: true });
    }
  }
  pieces.push({ kind: "stream", text: stream });
  for (let index = 0; index < instructions.length; index += 1) {
    const item = instructions[index];
    if (!item || item.applied || covered.has(index)) continue;
    pieces.push({ kind: "instruction", text: item.text, applied: false });
  }
  return pieces;
}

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
  if (kind === "steer-applied") {
    return markSteersApplied(live, delta.text ? [delta.text] : []);
  }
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
