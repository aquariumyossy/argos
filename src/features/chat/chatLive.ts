export type LiveStep = {
  kind: "thinking" | "tool" | "aside";
  text: string;
};

/** Short reply, process, and answer that stay above an instruction once it is taken in. */
export type LivePrelude = {
  quick: string;
  steps: LiveStep[];
  /** Answer saved before this instruction. Empty when the boundary kept none. */
  answer: string;
};

/** One instruction typed while a reply is still being generated. */
export type LiveInstruction = {
  text: string;
  /** Included in a model call at a boundary. False while it is still queued. */
  applied: boolean;
  /** Null until the instruction is taken in or held for a revision. */
  before: LivePrelude | null;
  /**
   * Answer saved after this instruction. A revision keeps the earlier answer
   * here and streams the rewritten one below it.
   */
  answerBelow: string;
  /** Lines taken in together share a batch and are shown as one saved row. */
  batch: number;
  /** Pinned above the stream while a revision is still running. */
  held: boolean;
  /** Unix seconds when the user sent this instruction. */
  createdAt?: number;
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
  /**
   * Answer a revision will save after the steer. Set just before `steer-applied`.
   * Empty on an ordinary boundary, where the on-screen answer is saved before the steer.
   */
  answerAfterSteer: string;
  /** The next steer-applied continues the open batch instead of starting one. */
  joining: boolean;
  batch: number;
};

export function queueLiveInstruction(live: LiveGeneration, text: string): LiveGeneration {
  return {
    ...live,
    instructions: [
      ...live.instructions,
      {
        text,
        applied: false,
        before: null,
        answerBelow: "",
        batch: 0,
        held: false,
        createdAt: Math.floor(Date.now() / 1000),
      },
    ],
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
function emptyPrelude(): LivePrelude {
  return { quick: "", steps: [], answer: "" };
}

/**
 * A tool round saves the text that was on screen as the answer before the steer.
 * The live view had folded that text into the process card. Lift the last aside
 * back out so it is a visible answer, matching the reloaded transcript.
 */
function splitAnswer(steps: LiveStep[], stream: string): { steps: LiveStep[]; answer: string } {
  if (stream.trim()) return { steps, answer: stream };
  for (let index = steps.length - 1; index >= 0; index -= 1) {
    const step = steps[index];
    if (step?.kind === "aside" && step.text.trim()) {
      return { steps: steps.filter((_, at) => at !== index), answer: step.text };
    }
  }
  return { steps, answer: "" };
}

/** Fold the active thought or tool into the parked process, matching a finished turn. */
function parkedSteps(live: LiveGeneration): LiveStep[] {
  const steps = [...(live.steps ?? [])];
  if (live.thinking.trim()) steps.push({ kind: "thinking", text: live.thinking });
  if (live.toolHint.trim()) steps.push({ kind: "tool", text: live.toolHint });
  return steps;
}

export function markSteersApplied(
  live: LiveGeneration,
  lines: readonly string[],
): LiveGeneration {
  if (lines.length === 0) return live;
  let cursor = 0;
  let changed = false;
  let captured = live.joining;
  const batch = live.joining ? live.batch : live.batch + 1;
  const keptAfter = (live.answerAfterSteer ?? "").trim();
  const instructions = live.instructions.map((item) => ({ ...item }));
  for (const line of lines) {
    const index = instructions.findIndex(
      (item, at) => at >= cursor && !item.applied && item.text === line,
    );
    if (index < 0) continue;
    const existing = instructions[index];
    if (!existing) continue;
    if (captured || existing.held) {
      instructions[index] = {
        ...existing,
        applied: true,
        held: false,
        batch: existing.batch > 0 ? existing.batch : batch,
      };
    } else {
      const parked = parkedSteps(live);
      const split = keptAfter ? { steps: parked, answer: "" } : splitAnswer(parked, live.stream);
      instructions[index] = {
        ...existing,
        applied: true,
        held: false,
        batch,
        before: { quick: live.quick, steps: split.steps, answer: split.answer },
        answerBelow: keptAfter ? live.answerAfterSteer : "",
      };
    }
    captured = true;
    cursor = index + 1;
    changed = true;
  }
  if (!changed) return live;
  const fresh = !live.joining;
  return {
    ...live,
    instructions,
    joining: true,
    batch,
    quick: fresh ? "" : live.quick,
    steps: fresh ? [] : live.steps,
    thinking: fresh ? "" : live.thinking,
    toolHint: fresh ? "" : live.toolHint,
    status: fresh ? "" : live.status,
    stream: fresh && !keptAfter ? "" : live.stream,
    answerAfterSteer: "",
  };
}

/** Pin queued instructions above the revision stream and keep the earlier answer under them. */
export function holdPendingSteers(live: LiveGeneration, answer: string): LiveGeneration {
  if (!live.instructions.some((item) => !item.applied && !item.held)) {
    return { ...live, answerAfterSteer: answer };
  }
  const batch = live.batch + 1;
  const parked = parkedSteps(live);
  let first = true;
  const instructions = live.instructions.map((item) => {
    if (item.applied || item.held) return item;
    const next = {
      ...item,
      held: true,
      batch,
      before: first ? { quick: live.quick, steps: parked, answer: "" } : emptyPrelude(),
      answerBelow: first ? answer : "",
    };
    first = false;
    return next;
  });
  return {
    ...live,
    instructions,
    quick: "",
    steps: [],
    thinking: "",
    toolHint: "",
    status: "",
    stream: "",
    answerAfterSteer: answer,
    joining: true,
    batch,
  };
}

export type LiveTailPiece =
  | { kind: "quick"; text: string }
  | { kind: "process"; steps: LiveStep[] }
  | { kind: "answer"; text: string }
  | { kind: "instruction"; text: string; applied: boolean; createdAt?: number }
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
  prompt: string,
): Set<number> {
  const covered = new Set<number>();
  const promptText = prompt.trim();
  const promptIsKnown =
    !promptText ||
    messages.some(
      (message) =>
        message.role === "user" &&
        !!message.id &&
        knownIds.has(message.id) &&
        message.content.trim() === promptText,
    );
  let skippedPrompt = promptIsKnown;
  let cursor = 0;
  for (const message of messages) {
    if (message.role !== "user" || !isFreshRow(message, knownIds)) continue;
    if (!skippedPrompt && message.content.trim() === promptText) {
      skippedPrompt = true;
      continue;
    }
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
function pushAnswer(
  pieces: LiveTailPiece[],
  text: string,
  answers: readonly string[],
  usedAnswers: Set<number>,
) {
  const above = text.trim();
  if (!above) return;
  const found = answers.findIndex((row, at) => row === above && !usedAnswers.has(at));
  if (found >= 0) usedAnswers.add(found);
  else pieces.push({ kind: "answer", text });
}

export function planLiveTail(
  messages: readonly TailMessage[],
  knownIds: ReadonlySet<string>,
  instructions: readonly LiveInstruction[],
  stream: string,
  prompt = "",
): LiveTailPiece[] {
  const covered = coveredInstructionIndexes(instructions, messages, knownIds, prompt);
  const answers = freshAnswerContents(messages, knownIds);
  const usedAnswers = new Set<number>();
  const pieces: LiveTailPiece[] = [];
  let index = 0;
  while (index < instructions.length) {
    const item = instructions[index];
    if (!item || (!item.applied && !item.held)) {
      index += 1;
      continue;
    }
    let end = index + 1;
    while (end < instructions.length) {
      const next = instructions[end];
      if (
        !next ||
        (!next.applied && !next.held) ||
        item.batch <= 0 ||
        next.batch !== item.batch
      ) {
        break;
      }
      end += 1;
    }
    const group = instructions.slice(index, end);
    const allSaved = group.every((_, offset) => covered.has(index + offset));
    if (!allSaved) {
      const before = group[0]?.before;
      if (before) {
        const quick = before.quick.trim();
        const quickShown = messages.some(
          (message) =>
            isFreshRow(message, knownIds) &&
            message.kind === "quick" &&
            message.content.trim() === quick,
        );
        if (quick && !quickShown) pieces.push({ kind: "quick", text: before.quick });
        if (before.steps.length > 0) pieces.push({ kind: "process", steps: before.steps });
        pushAnswer(pieces, before.answer, answers, usedAnswers);
      }
      pieces.push({
        kind: "instruction",
        text: group.map((row) => row.text).join("\n"),
        applied: group.every((row) => row.applied),
        ...(typeof group[0]?.createdAt === "number" ? { createdAt: group[0].createdAt } : {}),
      });
    }
    for (const row of group) pushAnswer(pieces, row.answerBelow, answers, usedAnswers);
    index = end;
  }
  pieces.push({ kind: "stream", text: stream });
  for (let pending = 0; pending < instructions.length; pending += 1) {
    const item = instructions[pending];
    if (!item || item.applied || item.held || covered.has(pending)) continue;
    pieces.push({
      kind: "instruction",
      text: item.text,
      applied: false,
      ...(typeof item.createdAt === "number" ? { createdAt: item.createdAt } : {}),
    });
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
function closeOpenBatch(live: LiveGeneration): LiveGeneration {
  const waiting = live.instructions.some((item) => item.held && !item.applied);
  if (waiting || !live.joining) return live;
  return { ...live, joining: false };
}

export function applyChatDelta(live: LiveGeneration, delta: ChatDelta): LiveGeneration {
  if (delta.threadId !== live.threadId) return live;
  const kind = delta.kind ?? "content";
  if (kind === "steer-hold") return holdPendingSteers(live, delta.text);
  if (kind === "steer-after") return { ...live, answerAfterSteer: delta.text };
  if (kind === "steer-applied") {
    return markSteersApplied(live, delta.text ? [delta.text] : []);
  }
  const base = closeOpenBatch(live);
  const steps = base.steps ?? [];
  if (kind === "quick-reset") {
    return { ...base, quick: "" };
  }
  if (kind === "quick") {
    return { ...base, quick: base.quick + delta.text };
  }
  if (kind === "reset") {
    return { ...base, stream: "", thinking: "", toolHint: "", status: "", steps };
  }
  if (kind === "reasoning") {
    let next = steps;
    let toolHint = base.toolHint;
    if (toolHint.trim()) {
      next = pushStep(next, { kind: "tool", text: toolHint });
      toolHint = "";
    }
    return {
      ...base,
      status: "",
      steps: next,
      toolHint,
      thinking: base.thinking + delta.text,
    };
  }
  if (kind === "tool") {
    const hint = delta.text.trim() || "インデックスを検索しています…";
    let next = steps;
    if (base.toolHint.trim() && base.toolHint !== hint) {
      next = pushStep(next, { kind: "tool", text: base.toolHint });
    }
    if (base.thinking.trim()) {
      next = pushStep(next, { kind: "thinking", text: base.thinking });
    }
    if (base.stream.trim()) {
      next = pushStep(next, { kind: "aside", text: base.stream });
    }
    return {
      ...base,
      status: "",
      steps: next,
      thinking: "",
      stream: "",
      toolHint: hint,
    };
  }
  if (kind === "status") {
    return { ...base, status: delta.text, steps };
  }
  let next = steps;
  let thinking = base.thinking;
  let toolHint = base.toolHint;
  if (toolHint.trim()) {
    next = pushStep(next, { kind: "tool", text: toolHint });
    toolHint = "";
  }
  if (thinking.trim()) {
    next = pushStep(next, { kind: "thinking", text: thinking });
    thinking = "";
  }
  return {
    ...base,
    status: "",
    steps: next,
    thinking,
    toolHint,
    stream: base.stream + delta.text,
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
