import {
  continueNoteLabel,
  continueRoutineLabel,
  type ContinueNote,
  type ContinueRoutineRun,
} from "./chatContinuation";

type Props = {
  notes: ContinueNote[];
  runs: ContinueRoutineRun[];
  modelReady: boolean;
  onPickNote: (note: ContinueNote) => void;
  onOpenRun: (run: ContinueRoutineRun) => void;
  onOpenSettings: () => void;
};

export function ChatEmptyContinue({
  notes,
  runs,
  modelReady,
  onPickNote,
  onOpenRun,
  onOpenSettings,
}: Props) {
  const quiet = notes.length === 0 && runs.length === 0;
  return (
    <div className="chat-empty-continue">
      {notes.length > 0 ? (
        <section className="chat-continue-block" aria-label="直近のノート">
          <h2 className="chat-continue-heading">直近のノート</h2>
          <ul className="chat-continue-list">
            {notes.map((note) => (
              <li key={note.id}>
                <button
                  type="button"
                  className="chat-continue-item btn btn-secondary"
                  onClick={() => onPickNote(note)}
                >
                  {continueNoteLabel(note)}
                </button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {runs.length > 0 ? (
        <section className="chat-continue-block" aria-label="未読の行動予定">
          <h2 className="chat-continue-heading">未読の行動予定</h2>
          <ul className="chat-continue-list">
            {runs.map((run) => (
              <li key={run.id}>
                <button
                  type="button"
                  className="chat-continue-item btn btn-secondary"
                  onClick={() => onOpenRun(run)}
                >
                  {continueRoutineLabel(run)}
                </button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {quiet ? <div className="chat-empty-quiet" aria-hidden="true" /> : null}
      {!modelReady ? (
        <p className="chat-empty-settings">
          <button type="button" className="chat-empty-settings-link btn btn-secondary" onClick={onOpenSettings}>
            設定でモデルを指定
          </button>
        </p>
      ) : null}
    </div>
  );
}
