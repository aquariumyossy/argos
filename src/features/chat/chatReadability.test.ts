import { describe, expect, it } from "vitest";
import { applyChatDelta, type LiveGeneration } from "./chatLive";
import {
  countLiveSteps,
  layoutTranscript,
  liveActivityLabel,
  liveProcessEntries,
  parseCitedNumbers,
  planSearchBadges,
  processSummaryLabel,
  searchDisclosureLabel,
  sourcesForFinishedAnswer,
  type SearchSource,
  type TranscriptMessage,
} from "./chatReadability";

function source(partial: Partial<SearchSource> & Pick<SearchSource, "id">): SearchSource {
  return {
    sortOrder: 0,
    origin: "tool",
    kind: "text",
    path: partial.id,
    citeNo: 0,
    ...partial,
  };
}

const live = (threadId = "thread-a"): LiveGeneration => ({
  threadId,
  stream: "",
  thinking: "",
  toolHint: "",
  status: "",
  steps: [],
  quick: "",
  instructions: [],
  answerAfterSteer: "",
  joining: false,
  batch: 0,
});

describe("search badge plan", () => {
  const manual = source({
    id: "manual",
    origin: "attach",
    kind: "text",
    path: "C:/docs/契約書.txt",
    title: "契約書.txt",
    citeNo: 4,
    sortOrder: 1,
  } as SearchSource);
  const note = source({
    id: "note",
    origin: "tool",
    kind: "note",
    path: "note:abc",
    citeNo: 5,
    sortOrder: 2,
  });
  const indexA = source({
    id: "a",
    kind: "text",
    path: "C:/docs/a.docx",
    citeNo: 1,
    sortOrder: 3,
  });
  const indexB = source({
    id: "b",
    kind: "remote",
    path: "C:/docs/b.xlsx",
    citeNo: 2,
    sortOrder: 4,
  });
  const web = source({
    id: "w",
    kind: "web",
    path: "https://example.com/law",
    citeNo: 23,
    sortOrder: 5,
  });
  const discovered = [indexA, indexB, web];

  it("collapses discovered index and web hits while streaming", () => {
    const plan = planSearchBadges([manual, note, ...discovered], { streaming: true });
    expect(plan.visible.map((row) => row.id)).toEqual(["manual", "note"]);
    expect(plan.collapsed.map((row) => row.id)).toEqual(["a", "b", "w"]);
    expect(searchDisclosureLabel(plan.collapsed.length)).toBe("検索結果（3件）");
  });

  it("keeps only search hits whose [n] appears in the finished answer", () => {
    const plan = planSearchBadges([manual, note, ...discovered], {
      streaming: false,
      answerText: "索引は [1]、ウェブは [23] を参照。",
    });
    expect(plan.visible.map((row) => row.id)).toEqual(["manual", "note", "a", "w"]);
    expect(plan.collapsed.map((row) => row.id)).toEqual(["b"]);
    expect(searchDisclosureLabel(plan.collapsed.length)).toBe("検索結果（1件）");
  });

  it("keeps a collapsed disclosure when the answer cites nothing", () => {
    const plan = planSearchBadges([manual, note, ...discovered], {
      streaming: false,
      answerText: "該当する記述はありません。",
    });
    expect(plan.visible.map((row) => row.id)).toEqual(["manual", "note"]);
    expect(plan.collapsed.map((row) => row.id)).toEqual(["a", "b", "w"]);
    expect(plan.collapsed).toHaveLength(3);
  });

  it("does not treat a markdown link as a citation", () => {
    expect([...parseCitedNumbers("参照 [1](https://example.com) と [2] と [0]")] ).toEqual([2]);
    expect(parseCitedNumbers("図 A[\"請求 [12]\"]").has(12)).toBe(true);
    const plan = planSearchBadges([indexA, web], {
      streaming: false,
      answerText: "詳細は [1](https://example.com/a) を見てください。",
    });
    expect(plan.visible).toEqual([]);
    expect(plan.collapsed.map((row) => row.id)).toEqual(["a", "w"]);
  });

  it("prefers the cited row and does not repeat a remembered hit on a later answer", () => {
    const held = [
      source({ id: "a", citeNo: 1, sortOrder: 1 }),
      source({ id: "b", citeNo: 2, sortOrder: 2 }),
    ];
    const cited = [
      source({
        id: "a",
        citeNo: 1,
        sortOrder: 1,
        citedAssistantMessageId: "answer",
        injectedUserMessageId: "user",
      }),
    ];
    const uncited = [source({ id: "b", citeNo: 2, sortOrder: 2 })];
    const remembered = new Set(["a", "b"]);
    const pool = sourcesForFinishedAnswer({
      cited,
      held,
      uncitedInThread: uncited,
      rememberedIds: remembered,
      includeDangling: true,
    });
    expect(pool.map((row) => row.id)).toEqual(["a", "b"]);
    expect(pool.find((row) => row.id === "a")?.citedAssistantMessageId).toBe("answer");
    const danglingOnly = sourcesForFinishedAnswer({
      cited: [],
      held: [],
      uncitedInThread: uncited,
      rememberedIds: new Set(),
      includeDangling: true,
    });
    expect(danglingOnly.map((row) => row.id)).toEqual(["b"]);
  });
});

describe("process disclosure", () => {
  function msg(
    partial: Partial<TranscriptMessage> & Pick<TranscriptMessage, "id" | "role">,
  ): TranscriptMessage {
    return { content: "", ...partial };
  }

  function calls(names: string[]): string {
    return JSON.stringify(
      names.map((name, index) => ({
        id: `c${index}`,
        type: "function",
        function: { name, arguments: "{}" },
      })),
    );
  }

  const notice = "Wordファイルを保存しました（Argos の出力フォルダ）";

  it("collapses a multi-step turn and leaves the notice and answer outside", () => {
    const items = layoutTranscript([
      msg({ id: "u", role: "user", content: "直して" }),
      msg({
        id: "a1",
        role: "assistant",
        reasoning: "考え1",
        toolCalls: calls(["search_index", "read_unit"]),
      }),
      msg({ id: "t1", role: "tool", toolName: "search_index", content: "ヒット" }),
      msg({ id: "t2", role: "tool", toolName: "read_unit", content: "本文" }),
      msg({
        id: "a2",
        role: "assistant",
        reasoning: "考え2",
        toolCalls: calls(["edit_office"]),
        content: "編集します。",
      }),
      msg({ id: "t3", role: "tool", toolName: "edit_office", content: "保存した" }),
      msg({ id: "n", role: "assistant", kind: "notice", content: notice }),
      msg({ id: "a3", role: "assistant", content: "できました。" }),
    ]);
    expect(items.map((item) => item.kind)).toEqual([
      "message",
      "process",
      "message",
      "message",
    ]);
    const process = items[1];
    if (process.kind !== "process") throw new Error("process item missing");
    expect(process.thinkingCount).toBe(2);
    expect(process.toolCount).toBe(3);
    expect(processSummaryLabel(process.thinkingCount, process.toolCount)).toBe(
      "処理の過程（思考 2回・ツール 3回）",
    );
    expect(process.entries.map((entry) => entry.type)).toEqual([
      "thinking",
      "calls",
      "tool",
      "tool",
      "thinking",
      "calls",
      "aside",
      "tool",
    ]);
    expect(process.artifactMessageIds).toEqual(["a1", "t1", "t2", "a2", "t3"]);
    const noticeItem = items[2];
    const answer = items[3];
    if (noticeItem.kind !== "message" || answer.kind !== "message") {
      throw new Error("visible messages missing");
    }
    expect(noticeItem.message.content).toBe(notice);
    expect(answer.isAnswer).toBe(true);
    expect(answer.message.content).toBe("できました。");
    expect(answer.suppressProcess).toBe(false);
    expect(process.entries.some((entry) => entry.type === "aside" && entry.text === "できました。")).toBe(
      false,
    );
  });

  it("puts a single finished thought above the answer", () => {
    const items = layoutTranscript([
      msg({ id: "u", role: "user", content: "質問" }),
      msg({
        id: "a",
        role: "assistant",
        content: "回答です",
        reasoning: "隠れた思考です",
      }),
    ]);
    expect(items.map((item) => item.kind)).toEqual(["message", "process", "message"]);
    const process = items[1];
    const answer = items[2];
    if (process.kind !== "process" || answer.kind !== "message") {
      throw new Error("layout missing");
    }
    expect(processSummaryLabel(process.thinkingCount, process.toolCount)).toBe(
      "処理の過程（思考 1回）",
    );
    expect(answer.suppressProcess).toBe(true);
    expect(answer.message.content).toBe("回答です");
  });

  it("keeps the short reply and an earlier answer visible beside the tools", () => {
    const items = layoutTranscript([
      msg({ id: "u", role: "user", content: "質問" }),
      msg({ id: "q", role: "assistant", kind: "quick", content: "確認します。" }),
      msg({
        id: "a1",
        role: "assistant",
        toolCalls: calls(["search_index"]),
        content: "調べます。",
      }),
      msg({ id: "t1", role: "tool", toolName: "search_index", content: "ヒット" }),
      msg({ id: "a2", role: "assistant", content: "一度目の答えです。" }),
      msg({ id: "a3", role: "assistant", content: "二度目の答えです。" }),
    ]);
    expect(items.map((item) => item.kind)).toEqual([
      "message",
      "message",
      "process",
      "message",
      "message",
    ]);
    expect(items[1]).toMatchObject({
      kind: "message",
      message: { content: "確認します。" },
    });
    const process = items[2];
    if (process.kind !== "process") throw new Error("process missing");
    expect(process.entries.some((entry) => entry.type === "aside" && entry.text.includes("一度目"))).toBe(
      false,
    );
    expect(items[3]).toMatchObject({ kind: "message", message: { content: "一度目の答えです。" } });
    expect(items[4]).toMatchObject({
      kind: "message",
      isAnswer: true,
      message: { content: "二度目の答えです。" },
    });
  });

  it("leaves a plain answer without a process row", () => {
    const items = layoutTranscript([
      msg({ id: "u", role: "user", content: "質問" }),
      msg({ id: "a", role: "assistant", content: "回答です" }),
    ]);
    expect(items).toHaveLength(2);
    expect(items.every((item) => item.kind === "message")).toBe(true);
  });

  it("does not treat a routine post as the latest answer", () => {
    const items = layoutTranscript([
      msg({ id: "u", role: "user", content: "調べて" }),
      msg({ id: "a", role: "assistant", content: "契約は成立しています [1]" }),
      msg({
        id: "r",
        role: "assistant",
        kind: "routine",
        content: "【行動予定: 毎朝の確認】（2026-12-22 16:38）\n根拠は [1] です。",
      }),
    ]);
    const answers = items.filter((item) => item.kind === "message" && item.isAnswer);
    expect(answers).toHaveLength(1);
    expect(answers[0]?.kind === "message" ? answers[0].message.id : "").toBe("a");
  });

  it("shows the page-check line in the tool result", () => {
    const line = "ページ画像1枚を確認しました（この送信で1回目）";
    const items = layoutTranscript([
      msg({ id: "u", role: "user", content: "契約書を作って" }),
      msg({
        id: "a1",
        role: "assistant",
        toolCalls: calls(["create_docx"]),
        content: "",
      }),
      msg({
        id: "t1",
        role: "tool",
        toolName: "create_docx",
        content: `${line}\nWordファイル『契約.docx』を保存しました。`,
      }),
      msg({ id: "a2", role: "assistant", content: "保存しました。" }),
    ]);
    const process = items.find((item) => item.kind === "process");
    if (!process || process.kind !== "process") throw new Error("process missing");
    const tool = process.entries.find((entry) => entry.type === "tool");
    if (!tool || tool.type !== "tool") throw new Error("tool entry missing");
    expect(tool.name).toBe("create_docx");
    expect(tool.content.startsWith(line)).toBe(true);
    expect(tool.content).not.toContain("data:image");
  });
});

describe("live process steps", () => {
  it("names the active tool and counts completed rounds", () => {
    let state = live();
    state = applyChatDelta(state, { threadId: "thread-a", kind: "reasoning", text: "探す" });
    state = applyChatDelta(state, { threadId: "thread-a", kind: "tool", text: "search_index…" });
    state = applyChatDelta(state, { threadId: "thread-a", kind: "reasoning", text: "読む" });
    state = applyChatDelta(state, { threadId: "thread-a", kind: "tool", text: "read_unit…" });
    state = applyChatDelta(state, { threadId: "thread-a", kind: "reasoning", text: "書く" });
    state = applyChatDelta(state, { threadId: "thread-a", kind: "tool", text: "edit_office…" });
    expect(state.toolHint).toBe("edit_office…");
    expect(state.thinking).toBe("");
    expect(countLiveSteps(state.steps)).toEqual({ thinking: 3, tools: 2 });
    expect(liveActivityLabel(state)).toBe("処理中: edit_office（全6ステップ）");
    expect(processSummaryLabel(3, 2)).toBe("処理の過程（思考 3回・ツール 2回）");
    const entries = liveProcessEntries(state.steps);
    expect(entries.map((entry) => entry.type)).toEqual([
      "thinking",
      "tool",
      "thinking",
      "tool",
      "thinking",
    ]);
    expect(entries.filter((entry) => entry.type === "tool").map((entry) => entry.name)).toEqual([
      "search_index",
      "read_unit",
    ]);
    state = applyChatDelta(state, { threadId: "thread-a", text: "できました [1]" });
    expect(state.stream).toBe("できました [1]");
    expect(state.toolHint).toBe("");
    expect(liveActivityLabel(state)).toBe("");
    expect(state.steps[state.steps.length - 1]).toEqual({ kind: "tool", text: "edit_office…" });
  });

  it("shows the current thought as the only step before any tool", () => {
    const state = applyChatDelta(live(), {
      threadId: "thread-a",
      kind: "reasoning",
      text: "考え",
    });
    expect(liveActivityLabel(state)).toBe("処理中: 思考");
    expect(state.steps).toEqual([]);
  });
});
