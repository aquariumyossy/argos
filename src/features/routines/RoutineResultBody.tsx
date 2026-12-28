import { AssistantBody } from "../chat/AssistantBody";

const EMPTY_CITES = new Set<number>();

/** Same Markdown renderer the chat view uses for assistant replies. */
export function RoutineResultBody({
  text,
  onOpenNote,
}: {
  text: string;
  onOpenNote?: (id: string) => void;
}) {
  return (
    <div className="routines-result-md">
      <AssistantBody
        text={text}
        citeNos={EMPTY_CITES}
        onCite={() => undefined}
        onOpenNote={onOpenNote}
        onChoice={() => undefined}
        choicesDisabled
      />
    </div>
  );
}
