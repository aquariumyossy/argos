import { UNAPPLIED_INSTRUCTION_LABEL } from "./chatLive";
import {
  TIMELINE_CLAMP_LINES,
  TIMELINE_EMPTY_LABEL,
  type TimelineEntry,
} from "./chatTimeline";

/** User prompts for the open conversation, oldest at the top. */
export function ChatTimelinePane({
  entries,
  onJump,
}: {
  entries: readonly TimelineEntry[];
  onJump: (messageId: string) => void;
}) {
  if (entries.length === 0) {
    return <p className="chat-timeline-empty">{TIMELINE_EMPTY_LABEL}</p>;
  }
  return (
    <ol className="chat-timeline">
      {entries.map((entry) => (
        <li key={entry.id} className="chat-timeline-item">
          <span className="chat-timeline-mark" aria-hidden="true" />
          <button
            type="button"
            className="chat-timeline-node btn btn-secondary"
            data-timeline-message={entry.id}
            title={entry.full !== entry.text ? entry.full : undefined}
            aria-label={entry.text ? undefined : "質問"}
            onClick={() => onJump(entry.id)}
          >
            <span className="chat-timeline-text" style={{ WebkitLineClamp: TIMELINE_CLAMP_LINES }}>
              {entry.text}
            </span>
            {entry.unapplied ? (
              <span className="chat-timeline-badge">{UNAPPLIED_INSTRUCTION_LABEL}</span>
            ) : null}
          </button>
        </li>
      ))}
    </ol>
  );
}
