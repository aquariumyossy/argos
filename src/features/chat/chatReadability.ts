/** Presentation rules for search badges and the thinking/tool history. */

export type SearchSource = {
  id: string;
  origin?: string;
  kind?: string;
  path?: string;
  citeNo?: number;
  sortOrder: number;
  citedAssistantMessageId?: string;
  injectedUserMessageId?: string;
};

export type TranscriptMessage = {
  id: string;
  role: string;
  content: string;
  reasoning?: string;
  toolCalls?: string;
  toolName?: string;
  kind?: string;
};

export type ProcessEntry =
  | { type: "thinking"; messageId: string; text: string }
  | { type: "calls"; messageId: string; names: string[] }
  | { type: "tool"; messageId: string; name: string; content: string }
  | { type: "aside"; messageId: string; text: string };

export type TranscriptItem<T extends TranscriptMessage> =
  | {
      kind: "process";
      userId: string;
      hasAnswer: boolean;
      thinkingCount: number;
      toolCount: number;
      entries: ProcessEntry[];
      artifactMessageIds: string[];
    }
  | {
      kind: "message";
      message: T;
      userId: string;
      isAnswer: boolean;
      suppressProcess: boolean;
    };

export function isNoteSource(source: { kind?: string; path?: string }): boolean {
  return (
    (source.kind ?? "").toLowerCase() === "note" ||
    (source.path ?? "").trim().startsWith("note:")
  );
}

/** Index and web hits the model discovered. Notes and manual attachments are not. */
export function isDiscoveredSearchSource(source: {
  origin?: string;
  kind?: string;
  path?: string;
}): boolean {
  if ((source.origin ?? "").trim().toLowerCase() !== "tool") return false;
  return !isNoteSource(source);
}

/**
 * `[n]` in answer text. A markdown link `[n](url)` is not a citation.
 * Same rule as the backend's `parse_cited_nos`.
 */
export function parseCitedNumbers(text: string): Set<number> {
  const found = new Set<number>();
  const pattern = /\[(\d+)\](?!\()/g;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(text))) {
    const citeNo = Number(match[1]);
    if (citeNo > 0) found.add(citeNo);
  }
  return found;
}

export const UNCITED_ANSWER_NOTICE = "引用なし（以下の出典候補を参照してください）";

/** A tool hit kept under an answer that cited nothing. Same rule as the backend's `is_candidate`. */
export function isCandidateSource(source: {
  origin?: string;
  citedAssistantMessageId?: string;
  injectedUserMessageId?: string;
}): boolean {
  return (
    (source.origin ?? "").trim().toLowerCase() === "tool" &&
    !(source.injectedUserMessageId ?? "").trim() &&
    !!(source.citedAssistantMessageId ?? "").trim()
  );
}

/** `sources` are the rows stored under this answer. */
export function showsUncitedNotice(
  answerText: string,
  sources: readonly Parameters<typeof isCandidateSource>[0][],
): boolean {
  return (
    answerText.trim().length > 0 &&
    parseCitedNumbers(answerText).size === 0 &&
    sources.some(isCandidateSource)
  );
}

export function searchDisclosureLabel(count: number): string {
  return `検索結果（${count}件）`;
}

export function processSummaryLabel(thinking: number, tools: number): string {
  const parts: string[] = [];
  if (thinking > 0) parts.push(`思考 ${thinking}回`);
  if (tools > 0) parts.push(`ツール ${tools}回`);
  if (parts.length === 0) return "処理の過程";
  return `処理の過程（${parts.join("・")}）`;
}

export function toolActivityName(hint: string): string {
  const name = hint.trim().replace(/[.…]+$/u, "");
  return name || "ツール";
}

export function liveActivityLabel(input: {
  thinking: string;
  toolHint: string;
  steps: readonly { kind: string }[];
}): string {
  const hint = input.toolHint.trim();
  const thinking = input.thinking.trim();
  const active = hint ? toolActivityName(hint) : thinking ? "思考" : "";
  if (!active) return "";
  const total = input.steps.length + 1;
  if (active === "思考" && total === 1) return "処理中: 思考";
  return `処理中: ${active}（全${total}ステップ）`;
}

export function countLiveSteps(steps: readonly { kind: string }[]): {
  thinking: number;
  tools: number;
} {
  let thinking = 0;
  let tools = 0;
  for (const step of steps) {
    if (step.kind === "thinking") thinking += 1;
    else if (step.kind === "tool") tools += 1;
  }
  return { thinking, tools };
}

export type LiveStepLike = { kind: "thinking" | "tool" | "aside"; text: string };

export function liveProcessEntries(steps: readonly LiveStepLike[]): ProcessEntry[] {
  return steps.map((step, index) => {
    const messageId = `live-${index}`;
    if (step.kind === "thinking") {
      return { type: "thinking", messageId, text: step.text };
    }
    if (step.kind === "aside") {
      return { type: "aside", messageId, text: step.text };
    }
    return {
      type: "tool",
      messageId,
      name: toolActivityName(step.text),
      content: "",
    };
  });
}

export function planSearchBadges<T extends {
  origin?: string;
  kind?: string;
  path?: string;
  citeNo?: number;
}>(
  sources: readonly T[],
  mode: { streaming: true } | { streaming: false; answerText: string },
): { visible: T[]; collapsed: T[] } {
  if (mode.streaming) {
    const visible: T[] = [];
    const collapsed: T[] = [];
    for (const source of sources) {
      if (isDiscoveredSearchSource(source)) collapsed.push(source);
      else visible.push(source);
    }
    return { visible, collapsed };
  }
  const cited = parseCitedNumbers(mode.answerText);
  const visible: T[] = [];
  const collapsed: T[] = [];
  for (const source of sources) {
    if (!isDiscoveredSearchSource(source)) {
      visible.push(source);
      continue;
    }
    const citeNo = source.citeNo ?? 0;
    if (cited.size > 0 && citeNo > 0 && cited.has(citeNo)) visible.push(source);
    else collapsed.push(source);
  }
  return { visible, collapsed };
}

export function mergeSourcesById<T extends {
  id: string;
  sortOrder: number;
  citedAssistantMessageId?: string;
}>(lists: readonly (readonly T[])[]): T[] {
  const merged = new Map<string, T>();
  for (const list of lists) {
    for (const source of list) {
      const previous = merged.get(source.id);
      if (!previous) {
        merged.set(source.id, source);
        continue;
      }
      const previousCited = (previous.citedAssistantMessageId ?? "").trim();
      const nextCited = (source.citedAssistantMessageId ?? "").trim();
      if (!previousCited && nextCited) merged.set(source.id, source);
    }
  }
  return [...merged.values()].sort(
    (a, b) => a.sortOrder - b.sortOrder || a.id.localeCompare(b.id),
  );
}

export function danglingSearchSources<T extends SearchSource>(sources: readonly T[]): T[] {
  return sources.filter(
    (source) =>
      isDiscoveredSearchSource(source) &&
      !(source.citedAssistantMessageId ?? "").trim() &&
      !(source.injectedUserMessageId ?? "").trim(),
  );
}

/** Cited rows for this answer, plus discovered hits kept for the disclosure. */
export function sourcesForFinishedAnswer<T extends SearchSource>(input: {
  cited: readonly T[];
  held: readonly T[];
  uncitedInThread: readonly T[];
  rememberedIds: ReadonlySet<string>;
  includeDangling: boolean;
}): T[] {
  const dangling = input.includeDangling
    ? input.uncitedInThread.filter((source) => !input.rememberedIds.has(source.id))
    : [];
  return mergeSourcesById([
    input.held.filter(isDiscoveredSearchSource),
    dangling,
    input.cited,
  ]);
}

export function toolCallNames(raw: string | undefined): string[] {
  const text = (raw ?? "").trim();
  if (!text) return [];
  try {
    const parsed = JSON.parse(text) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed
      .map((item) => {
        if (!item || typeof item !== "object") return "";
        const row = item as { name?: unknown; function?: { name?: unknown } };
        if (typeof row.function?.name === "string") return row.function.name;
        if (typeof row.name === "string") return row.name;
        return "";
      })
      .filter((name) => name.trim().length > 0);
  } catch {
    return [];
  }
}

function isNoticeMessage(message: { kind?: string }): boolean {
  return message.kind === "notice";
}

function isQuickMessage(message: { kind?: string }): boolean {
  return message.kind === "quick";
}

function isRoutineMessage(message: { kind?: string }): boolean {
  return message.kind === "routine";
}

function lastAnswerIndex<T extends TranscriptMessage>(body: readonly T[]): number {
  for (let index = body.length - 1; index >= 0; index -= 1) {
    const message = body[index];
    if (
      message.role === "assistant" &&
      !isNoticeMessage(message) &&
      !isQuickMessage(message) &&
      !isRoutineMessage(message)
    ) {
      return index;
    }
  }
  return -1;
}

function toolCountOf(entries: readonly ProcessEntry[]): number {
  let results = 0;
  let calls = 0;
  for (const entry of entries) {
    if (entry.type === "tool") results += 1;
    if (entry.type === "calls") calls += entry.names.length;
  }
  return Math.max(results, calls);
}

function messageItems<T extends TranscriptMessage>(
  body: readonly T[],
  userId: string,
  answerId: string,
): TranscriptItem<T>[] {
  return body.map((message) => ({
    kind: "message",
    message,
    userId,
    isAnswer: answerId !== "" && message.id === answerId,
    suppressProcess: false,
  }));
}

function layoutTurn<T extends TranscriptMessage>(
  body: readonly T[],
  userId: string,
): TranscriptItem<T>[] {
  const answerAt = lastAnswerIndex(body);
  const answerId = answerAt >= 0 ? body[answerAt].id : "";
  let hasProcess = false;
  for (const message of body) {
    if (message.role === "tool") hasProcess = true;
    if (message.role === "assistant" && !isNoticeMessage(message)) {
      if ((message.reasoning ?? "").trim() || toolCallNames(message.toolCalls).length > 0) {
        hasProcess = true;
      }
    }
  }
  if (!hasProcess) return messageItems(body, userId, answerId);

  const entries: ProcessEntry[] = [];
  const artifactMessageIds: string[] = [];
  const visible: { message: T; isAnswer: boolean; suppressProcess: boolean }[] = [];
  body.forEach((message, index) => {
    if (message.role === "tool") {
      entries.push({
        type: "tool",
        messageId: message.id,
        name: (message.toolName ?? "").trim() || "操作",
        content: message.content,
      });
      artifactMessageIds.push(message.id);
      return;
    }
    if (isQuickMessage(message)) {
      return;
    }
    if (message.role !== "assistant" || isNoticeMessage(message)) {
      visible.push({ message, isAnswer: false, suppressProcess: false });
      return;
    }
    const reasoning = (message.reasoning ?? "").trim();
    const names = toolCallNames(message.toolCalls);
    const isAnswer = index === answerAt;
    const text = message.content.trim();
    // A finished answer with no tool call stays on screen, including an earlier
    // answer kept when the same prompt is run again.
    if (names.length === 0 && text) {
      if (reasoning) {
        entries.push({ type: "thinking", messageId: message.id, text: reasoning });
      }
      visible.push({
        message,
        isAnswer,
        suppressProcess: reasoning.length > 0,
      });
      return;
    }
    if (reasoning) {
      entries.push({ type: "thinking", messageId: message.id, text: reasoning });
    }
    if (names.length > 0) {
      entries.push({ type: "calls", messageId: message.id, names });
    }
    if (isAnswer) {
      visible.push({
        message,
        isAnswer: true,
        suppressProcess: reasoning.length > 0 || names.length > 0,
      });
      return;
    }
    if (text) entries.push({ type: "aside", messageId: message.id, text });
    artifactMessageIds.push(message.id);
  });

  const items: TranscriptItem<T>[] = [];
  items.push({
    kind: "process",
    userId,
    hasAnswer: answerAt >= 0,
    thinkingCount: entries.filter((entry) => entry.type === "thinking").length,
    toolCount: toolCountOf(entries),
    entries,
    artifactMessageIds,
  });
  for (const row of visible) {
    items.push({
      kind: "message",
      message: row.message,
      userId,
      isAnswer: row.isAnswer,
      suppressProcess: row.suppressProcess,
    });
  }
  return items;
}

export function layoutTranscript<T extends TranscriptMessage>(
  messages: readonly T[],
): TranscriptItem<T>[] {
  const items: TranscriptItem<T>[] = [];
  let userId = "";
  let body: T[] = [];
  const flush = () => {
    if (body.length === 0) return;
    items.push(...layoutTurn(body, userId));
    body = [];
  };
  for (const message of messages) {
    if (message.role === "user") {
      flush();
      userId = message.id;
      items.push({
        kind: "message",
        message,
        userId,
        isAnswer: false,
        suppressProcess: false,
      });
      continue;
    }
    body.push(message);
  }
  flush();
  return items;
}
