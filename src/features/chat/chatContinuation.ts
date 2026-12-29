export const EMPTY_CONTINUE_LIMIT = 3;

export type ContinueNote = {
  id: string;
  title: string;
  updatedAt: number;
};

export type ContinueRoutineRun = {
  id: string;
  routineId: string;
  routineName: string;
  startedAt: number;
  pending: boolean;
};

/** Newest notes first. Ties keep the original order. */
export function recentNotesForContinue(
  notes: readonly ContinueNote[],
  limit = EMPTY_CONTINUE_LIMIT,
): ContinueNote[] {
  return [...notes]
    .sort((a, b) => b.updatedAt - a.updatedAt || 0)
    .slice(0, Math.max(0, limit));
}

/** Unread routine results, newest first. */
export function unreadRoutineRunsForContinue(
  runs: readonly ContinueRoutineRun[],
  limit = EMPTY_CONTINUE_LIMIT,
): ContinueRoutineRun[] {
  return runs
    .filter((run) => run.pending)
    .sort((a, b) => b.startedAt - a.startedAt || 0)
    .slice(0, Math.max(0, limit));
}

export function continueNoteLabel(note: ContinueNote): string {
  return note.title.trim() || "無題のノート";
}

export function continueRoutineLabel(run: ContinueRoutineRun): string {
  return run.routineName.trim() || "行動予定";
}
