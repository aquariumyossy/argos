import { describe, expect, it } from "vitest";
import {
  applyChatDelta,
  distanceFromBottom,
  dropLastLiveInstruction,
  followAfterUserScroll,
  markSteersApplied,
  messageListKey,
  planLiveTail,
  queueLiveInstruction,
  shouldFollowScrollToBottom,
  type LiveGeneration,
} from "./chatLive";

const live = (threadId: string, stream = ""): LiveGeneration => ({
  threadId,
  stream,
  thinking: "",
  toolHint: "",
  status: "",
  steps: [],
  instructions: [],
  answerAfterSteer: "",
  joining: false,
  batch: 0,
});

describe("stream routing", () => {
  it("keeps deltas on the originating thread after the view switches", () => {
    const origin = live("thread-a", "途中");
    const ignored = applyChatDelta(origin, {
      threadId: "thread-b",
      text: "混線",
    });
    expect(ignored).toBe(origin);
    const next = applyChatDelta(origin, {
      threadId: "thread-a",
      text: "の続き",
    });
    expect(next.threadId).toBe("thread-a");
    expect(next.stream).toBe("途中の続き");
  });

  it("tucks a finished thought when a tool starts and keeps it across reset", () => {
    const withThought = applyChatDelta(live("thread-a"), {
      threadId: "thread-a",
      kind: "reasoning",
      text: "考え",
    });
    expect(withThought.thinking).toBe("考え");
    expect(withThought.steps).toEqual([]);
    const withTool = applyChatDelta(withThought, {
      threadId: "thread-a",
      kind: "tool",
      text: "search_index…",
    });
    expect(withTool.toolHint).toBe("search_index…");
    expect(withTool.thinking).toBe("");
    expect(withTool.steps).toEqual([{ kind: "thinking", text: "考え" }]);
    const reset = applyChatDelta(withTool, {
      threadId: "thread-a",
      kind: "reset",
      text: "",
    });
    expect(reset.stream).toBe("");
    expect(reset.thinking).toBe("");
    expect(reset.toolHint).toBe("");
    expect(reset.status).toBe("");
    expect(reset.steps).toEqual([{ kind: "thinking", text: "考え" }]);
  });

  it("keeps completed rounds and clears only the partial answer", () => {
    const partial = applyChatDelta(
      applyChatDelta(live("thread-a", "途中まで"), {
        threadId: "thread-a",
        kind: "reasoning",
        text: "考え",
      }),
      { threadId: "thread-a", kind: "tool", text: "search_index…" },
    );
    const cleared = applyChatDelta(partial, {
      threadId: "thread-a",
      kind: "reset",
      text: "",
    });
    expect(cleared.stream).toBe("");
    expect(cleared.thinking).toBe("");
    expect(cleared.toolHint).toBe("");
    expect(cleared.steps).toEqual([
      { kind: "thinking", text: "考え" },
      { kind: "aside", text: "途中まで" },
    ]);
    const retrying = applyChatDelta(cleared, {
      threadId: "thread-a",
      kind: "status",
      text: "再試行中…",
    });
    expect(retrying.status).toBe("再試行中…");
    expect(retrying.stream).toBe("");
    expect(retrying.thinking).toBe("");
    const again = applyChatDelta(retrying, {
      threadId: "thread-a",
      text: "新しい答え",
    });
    expect(again.stream).toBe("新しい答え");
    expect(again.status).toBe("");
  });

  it("collapses each finished round and shows only the active tool", () => {
    let state = live("thread-a");
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "reasoning",
      text: "まず探す",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "tool",
      text: "search_index…",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "tool",
      text: "read_unit…",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "reasoning",
      text: "編集する",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "tool",
      text: "edit_office…",
    });
    expect(state.thinking).toBe("");
    expect(state.stream).toBe("");
    expect(state.toolHint).toBe("edit_office…");
    expect(state.steps).toEqual([
      { kind: "thinking", text: "まず探す" },
      { kind: "tool", text: "search_index…" },
      { kind: "tool", text: "read_unit…" },
      { kind: "thinking", text: "編集する" },
    ]);
    state = applyChatDelta(state, {
      threadId: "thread-a",
      text: "保存しました [1]",
    });
    expect(state.toolHint).toBe("");
    expect(state.stream).toBe("保存しました [1]");
    expect(state.steps[state.steps.length - 1]).toEqual({ kind: "tool", text: "edit_office…" });
  });

  it("ignores legacy quick deltas without changing live state", () => {
    const started = applyChatDelta(live("thread-a"), {
      threadId: "thread-a",
      kind: "quick",
      text: "確認します。",
    });
    expect(started).toEqual(live("thread-a"));
    const reset = applyChatDelta(
      {
        ...started,
        stream: "途中",
        instructions: [{ text: "結論を先に", applied: false, before: null, answerBelow: "", batch: 0, held: false }],
      },
      { threadId: "thread-a", kind: "reset", text: "" },
    );
    expect(reset.stream).toBe("");
    const cleared = applyChatDelta(reset, {
      threadId: "thread-a",
      kind: "quick-reset",
      text: "",
    });
    expect(cleared.stream).toBe("");
    expect(cleared.instructions).toEqual([
      { text: "結論を先に", applied: false, before: null, answerBelow: "", batch: 0, held: false },
    ]);
  });

  it("marks a queued instruction taken in without writing it into the answer", () => {
    const queued = queueLiveInstruction(
      queueLiveInstruction(live("thread-a", "途中"), "結論を先に"),
      "短くして",
    );
    expect(queued.instructions).toEqual([
      { text: "結論を先に", applied: false, before: null, answerBelow: "", batch: 0, held: false, createdAt: expect.any(Number) },
      { text: "短くして", applied: false, before: null, answerBelow: "", batch: 0, held: false, createdAt: expect.any(Number) },
    ]);
    const applied = applyChatDelta(queued, {
      threadId: "thread-a",
      kind: "steer-applied",
      text: "結論を先に",
    });
    expect(applied.stream).toBe("");
    expect(applied.instructions).toEqual([
      { text: "結論を先に", applied: true, before: { steps: [], answer: "途中" }, answerBelow: "", batch: 1, held: false, createdAt: expect.any(Number) },
      { text: "短くして", applied: false, before: null, answerBelow: "", batch: 0, held: false, createdAt: expect.any(Number) },
    ]);
    const followed = applyChatDelta(applied, {
      threadId: "thread-a",
      text: "反映",
    });
    expect(followed.stream).toBe("反映");
    expect(followed.instructions[0]?.before?.answer).toBe("途中");
    const resetAfter = applyChatDelta(followed, {
      threadId: "thread-a",
      kind: "reset",
      text: "",
    });
    expect(resetAfter.stream).toBe("");
    expect(resetAfter.instructions[0]?.before?.answer).toBe("途中");
    const again = markSteersApplied(resetAfter, ["短くして"]);
    expect(again.stream).toBe("");
    expect(again.instructions).toEqual([
      { text: "結論を先に", applied: true, before: { steps: [], answer: "途中" }, answerBelow: "", batch: 1, held: false, createdAt: expect.any(Number) },
      { text: "短くして", applied: true, before: { steps: [], answer: "" }, answerBelow: "", batch: 2, held: false, createdAt: expect.any(Number) },
    ]);
    const twins = queueLiveInstruction(
      queueLiveInstruction(live("thread-a"), "同じ"),
      "同じ",
    );
    const one = markSteersApplied(twins, ["同じ"]);
    expect(one.instructions.map((item) => item.applied)).toEqual([true, false]);
    expect(markSteersApplied(one, ["知らない指示"])).toBe(one);
    const dropped = dropLastLiveInstruction(one, "同じ");
    expect(dropped.instructions).toEqual([
      { text: "同じ", applied: true, before: { steps: [], answer: "" }, answerBelow: "", batch: 1, held: false, createdAt: expect.any(Number) },
    ]);
    expect(dropLastLiveInstruction(dropped, "別の文")).toBe(dropped);
  });

  it("keeps a taken-in instruction between the answer above it and the answer below", () => {
    const waiting = queueLiveInstruction(live("thread-a", "途中の答え"), "結論を先に書いて");
    expect(planLiveTail([], new Set(), waiting.instructions, waiting.stream)).toEqual([
      { kind: "stream", text: "途中の答え" },
      { kind: "instruction", text: "結論を先に書いて", applied: false, createdAt: expect.any(Number) },
    ]);
    const taken = markSteersApplied(waiting, ["結論を先に書いて"]);
    const followed = { ...taken, stream: "反映した答え" };
    expect(planLiveTail([], new Set(), followed.instructions, followed.stream)).toEqual([
      { kind: "answer", text: "途中の答え" },
      { kind: "instruction", text: "結論を先に書いて", applied: true, createdAt: expect.any(Number) },
      { kind: "stream", text: "反映した答え" },
    ]);
    const second = queueLiveInstruction(followed, "短くして");
    expect(
      planLiveTail([], new Set(), second.instructions, second.stream).map((piece) =>
        piece.kind === "instruction" ? `${piece.applied ? "done" : "wait"}:${piece.text}` : piece.kind,
      ),
    ).toEqual(["answer", "done:結論を先に書いて", "stream", "wait:短くして"]);
  });

  it("drops a reloaded instruction and the answer already saved above it", () => {
    const taken = markSteersApplied(
      queueLiveInstruction(live("thread-a", "途中の答え"), "結論を先に書いて"),
      ["結論を先に書いて"],
    );
    const messages = [
      { id: "old-user", role: "user", content: "最初の質問" },
      { id: "old-answer", role: "assistant", content: "前の回答" },
      { id: "saved-answer", role: "assistant", content: "途中の答え" },
      { id: "saved-steer", role: "user", content: "結論を先に書いて" },
    ];
    expect(
      planLiveTail(messages, new Set(["old-user", "old-answer"]), taken.instructions, "反映した答え"),
    ).toEqual([{ kind: "stream", text: "反映した答え" }]);
    expect(
      planLiveTail(
        [
          { id: "old-user", role: "user", content: "結論を先に書いて" },
          { id: "old-answer", role: "assistant", content: "途中の答え" },
        ],
        new Set(["old-user", "old-answer"]),
        taken.instructions,
        "反映した答え",
      ),
    ).toEqual([
      { kind: "answer", text: "途中の答え" },
      { kind: "instruction", text: "結論を先に書いて", applied: true, createdAt: expect.any(Number) },
      { kind: "stream", text: "反映した答え" },
    ]);
    const batch = markSteersApplied(
      queueLiveInstruction(
        queueLiveInstruction(live("thread-a", "途中の答え"), "一つ目"),
        "二つ目",
      ),
      ["一つ目", "二つ目"],
    );
    expect(
      planLiveTail(
        [{ id: "joined", role: "user", content: "一つ目\n二つ目" }],
        new Set(),
        batch.instructions,
        "",
      ).filter((piece) => piece.kind === "instruction"),
    ).toEqual([]);
  });

  it("parks process above a taken-in instruction", () => {
    let state = applyChatDelta(live("thread-a"), {
      threadId: "thread-a",
      kind: "reasoning",
      text: "考え",
    });
    state = applyChatDelta(state, { threadId: "thread-a", text: "途中の答え" });
    state = queueLiveInstruction(state, "結論を先に書いて");
    state = markSteersApplied(state, ["結論を先に書いて"]);
    state = { ...state, stream: "反映した答え" };
    expect(planLiveTail([], new Set(), state.instructions, state.stream)).toEqual([
      { kind: "process", steps: [{ kind: "thinking", text: "考え" }] },
      { kind: "answer", text: "途中の答え" },
      { kind: "instruction", text: "結論を先に書いて", applied: true, createdAt: expect.any(Number) },
      { kind: "stream", text: "反映した答え" },
    ]);
  });

  it("shows the text saved before a tool steer as a visible answer", () => {
    let state = applyChatDelta(live("thread-a"), {
      threadId: "thread-a",
      text: "調べています。",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "tool",
      text: "search_index…",
    });
    state = queueLiveInstruction(state, "結論を先に書いて");
    state = markSteersApplied(state, ["結論を先に書いて"]);
    state = { ...state, stream: "結論は解除できます。" };
    const pieces = planLiveTail([], new Set(), state.instructions, state.stream);
    expect(pieces.map((piece) => piece.kind)).toEqual([
      "process",
      "answer",
      "instruction",
      "stream",
    ]);
    const process = pieces[0];
    expect(
      process?.kind === "process" && process.steps.some((step) => step.kind === "aside"),
    ).toBe(false);
    expect(pieces[1]).toEqual({ kind: "answer", text: "調べています。" });
    expect(pieces[3]).toEqual({ kind: "stream", text: "結論は解除できます。" });
  });

  it("joins two steers taken in by one revision and keeps both answers below them", () => {
    let state = queueLiveInstruction(queueLiveInstruction(live("thread-a"), "一つ目"), "二つ目");
    state = { ...state, stream: "最初の答え" };
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "steer-hold",
      text: "最初の答え",
    });
    state = applyChatDelta(state, { threadId: "thread-a", kind: "reset", text: "" });
    state = applyChatDelta(state, { threadId: "thread-a", text: "書き直した答え" });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "steer-after",
      text: "最初の答え",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "steer-applied",
      text: "一つ目",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "steer-applied",
      text: "二つ目",
    });
    expect(planLiveTail([], new Set(), state.instructions, state.stream)).toEqual([
      { kind: "instruction", text: "一つ目\n二つ目", applied: true, createdAt: expect.any(Number) },
      { kind: "answer", text: "最初の答え" },
      { kind: "stream", text: "書き直した答え" },
    ]);
    const saved = planLiveTail(
      [
        { id: "steer", role: "user", content: "一つ目\n二つ目" },
        { id: "a1", role: "assistant", content: "最初の答え" },
      ],
      new Set(),
      state.instructions,
      "書き直した答え",
    );
    expect(saved).toEqual([{ kind: "stream", text: "書き直した答え" }]);
  });

  it("places a revised answer below the steer and keeps the earlier answer under it", () => {
    let state = applyChatDelta(live("thread-a"), { threadId: "thread-a", text: "最初の答え" });
    state = applyChatDelta(state, { threadId: "thread-a", kind: "reset", text: "" });
    state = applyChatDelta(state, { threadId: "thread-a", text: "書き直した答え" });
    state = queueLiveInstruction(state, "結論を先に書いて");
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "steer-after",
      text: "最初の答え",
    });
    state = applyChatDelta(state, {
      threadId: "thread-a",
      kind: "steer-applied",
      text: "結論を先に書いて",
    });
    expect(planLiveTail([], new Set(), state.instructions, state.stream)).toEqual([
      { kind: "instruction", text: "結論を先に書いて", applied: true, createdAt: expect.any(Number) },
      { kind: "answer", text: "最初の答え" },
      { kind: "stream", text: "書き直した答え" },
    ]);
  });

  it("does not treat the question row as the steer when the words match", () => {
    const taken = markSteersApplied(
      queueLiveInstruction(live("thread-a", "途中"), "同じ文"),
      ["同じ文"],
    );
    const hidden = planLiveTail(
      [{ id: "tmp-q", role: "user", content: "同じ文" }],
      new Set(),
      taken.instructions,
      "",
      "",
    );
    expect(hidden.some((piece) => piece.kind === "instruction")).toBe(false);
    const shown = planLiveTail(
      [{ id: "tmp-q", role: "user", content: "同じ文" }],
      new Set(),
      taken.instructions,
      "",
      "同じ文",
    );
    expect(shown.some((piece) => piece.kind === "instruction")).toBe(true);
  });

  it("ignores a heartbeat so the live answer stays unchanged", () => {
    const current = live("thread-a", "途中");
    const next = applyChatDelta(current, {
      threadId: "thread-a",
      kind: "heartbeat",
      text: "",
    });
    expect(next).toBe(current);
  });

  it("clears the subagent tool hint when a status line arrives", () => {
    const working = applyChatDelta(live("thread-a"), {
      threadId: "thread-a",
      kind: "tool",
      text: "サブエージェント（調査）…",
    });
    expect(working.toolHint).toContain("サブエージェント");
    const status = applyChatDelta(working, {
      threadId: "thread-a",
      kind: "status",
      text: "回答を書いています…",
    });
    expect(status.toolHint).toBe("");
    expect(status.status).toBe("回答を書いています…");
    expect(status.steps.some((step) => step.text.includes("サブエージェント"))).toBe(true);
  });

  it("keeps a summary status out of the answer stream", () => {
    const status = applyChatDelta(live("thread-a", "途中"), {
      threadId: "thread-a",
      kind: "status",
      text: "会話が長くなったため、古いやり取りを要約しています…",
    });
    expect(status.stream).toBe("途中");
    expect(status.status).toContain("要約しています");
    expect(status.toolHint).toBe("");
    const answer = applyChatDelta(status, {
      threadId: "thread-a",
      text: "続き",
    });
    expect(answer.status).toBe("");
    expect(answer.stream).toBe("途中続き");
  });
});

const VIEW_H = 120;
const LONG_H = 800;
const BOTTOM = LONG_H - VIEW_H;

describe("scroll follow", () => {
  function step(
    follow: boolean,
    anchor: number,
    scrollTop: number,
    scrollHeight = LONG_H,
    clientHeight = VIEW_H,
  ) {
    return followAfterUserScroll({
      follow,
      anchor,
      scrollTop,
      scrollHeight,
      clientHeight,
    });
  }

  it("keeps following when a shrink or resize leaves the log at the bottom", () => {
    const shrunk = step(true, BOTTOM, BOTTOM - 40, LONG_H - 40, VIEW_H);
    expect(distanceFromBottom(BOTTOM - 40, LONG_H - 40, VIEW_H)).toBe(0);
    expect(shrunk).toEqual({ follow: true, anchor: BOTTOM - 40 });

    const taller = step(true, BOTTOM, LONG_H - 200, LONG_H, 200);
    expect(distanceFromBottom(LONG_H - 200, LONG_H, 200)).toBe(0);
    expect(taller.follow).toBe(true);
  });

  it("does not stop when a wheel or key leaves the scroll position unchanged", () => {
    expect(step(true, 0, 0, 80, VIEW_H)).toEqual({ follow: true, anchor: 0 });
    expect(step(true, BOTTOM, BOTTOM)).toEqual({ follow: true, anchor: BOTTOM });
  });

  it("stays stopped after scrolling up 16px and then 1px down", () => {
    const up = step(true, BOTTOM, BOTTOM - 16);
    expect(up).toEqual({ follow: false, anchor: BOTTOM - 16 });
    const down = step(false, up.anchor, BOTTOM - 15);
    expect(distanceFromBottom(BOTTOM - 15, LONG_H, VIEW_H)).toBe(15);
    expect(down).toEqual({ follow: false, anchor: BOTTOM - 15 });
  });

  it("does not jump for a same-id reload or a diagram layout away from the bottom", () => {
    const ids = messageListKey(["u1", "a1"]);
    expect(messageListKey(["u1", "a1"])).toBe(ids);
    expect(messageListKey(["u1", "a1", "a2"])).not.toBe(ids);
    expect(
      shouldFollowScrollToBottom({ live: false, listChanged: false, atBottom: false }),
    ).toBe(false);
    expect(
      shouldFollowScrollToBottom({ live: false, listChanged: true, atBottom: false }),
    ).toBe(true);
    expect(
      shouldFollowScrollToBottom({ live: false, listChanged: false, atBottom: true }),
    ).toBe(true);
    expect(
      shouldFollowScrollToBottom({ live: true, listChanged: false, atBottom: false }),
    ).toBe(true);
  });

  it("resumes when a clamp moves up onto the bottom", () => {
    const up = step(true, BOTTOM, 500);
    expect(up.follow).toBe(false);
    const enlarged = step(false, 500, 400, LONG_H, 400);
    expect(distanceFromBottom(400, LONG_H, 400)).toBe(0);
    expect(enlarged).toEqual({ follow: true, anchor: 400 });
    const reset = step(false, 500, 400, 520, VIEW_H);
    expect(distanceFromBottom(400, 520, VIEW_H)).toBe(0);
    expect(reset).toEqual({ follow: true, anchor: 400 });
  });

  it("stops on an 8px upward step and resumes only at the bottom", () => {
    const up = step(true, BOTTOM, BOTTOM - 8);
    expect(up.follow).toBe(false);
    const notYet = step(false, up.anchor, BOTTOM - 3);
    expect(notYet.follow).toBe(false);
    const edge = step(false, notYet.anchor, BOTTOM - 2);
    expect(distanceFromBottom(BOTTOM - 2, LONG_H, VIEW_H)).toBe(2);
    expect(edge.follow).toBe(true);
  });
});
