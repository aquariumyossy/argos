import { describe, expect, it } from "vitest";
import {
  continueNoteLabel,
  recentNotesForContinue,
  unreadRoutineRunsForContinue,
} from "./chatContinuation";

describe("empty chat continuation", () => {
  it("keeps the three newest notes", () => {
    const notes = [
      { id: "a", title: "古い", updatedAt: 1 },
      { id: "b", title: "新しい", updatedAt: 9 },
      { id: "c", title: "中", updatedAt: 5 },
      { id: "d", title: "最新", updatedAt: 12 },
    ];
    expect(recentNotesForContinue(notes).map((note) => note.id)).toEqual(["d", "b", "c"]);
  });

  it("keeps unread routine results only", () => {
    const runs = [
      { id: "r1", routineId: "a", routineName: "朝の確認", startedAt: 2, pending: false },
      { id: "r2", routineId: "b", routineName: "期限", startedAt: 8, pending: true },
      { id: "r3", routineId: "c", routineName: "新着", startedAt: 4, pending: true },
    ];
    expect(unreadRoutineRunsForContinue(runs).map((run) => run.id)).toEqual(["r2", "r3"]);
  });

  it("falls back to a quiet untitled label", () => {
    expect(continueNoteLabel({ id: "n", title: "  ", updatedAt: 1 })).toBe("無題のノート");
  });
});
