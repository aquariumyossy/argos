import type { NoteLink } from "./noteLinks";

export function NoteOpenCards({
  notes,
  onOpen,
}: {
  notes: readonly NoteLink[];
  onOpen: (id: string) => void;
}) {
  if (notes.length === 0) return null;
  return (
    <div className="chat-note-cards">
      {notes.map((note) => {
        const title = note.title.trim() || "無題";
        const label = `ノート『${title}』を開く`;
        return (
          <button
            key={note.id}
            type="button"
            className="chat-note-open btn btn-text"
            onClick={() => onOpen(note.id)}
          >
            {label}
          </button>
        );
      })}
    </div>
  );
}
