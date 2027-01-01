import { useState } from "react";
import { PROMPT_COLLAPSE_LABEL, PROMPT_EXPAND_LABEL, promptIsLong } from "./userPrompt";

/** Collapses a long user prompt in the transcript. The full text stays in the message. */
export function UserPromptBody({ text }: { text: string }) {
  const long = promptIsLong(text);
  const [expanded, setExpanded] = useState(false);
  const collapsed = long && !expanded;
  return (
    <>
      <div className={collapsed ? "chat-msg-body chat-user-prompt is-collapsed" : "chat-msg-body"}>
        {text}
      </div>
      {long ? (
        <button
          type="button"
          className="chat-tpl btn btn-text"
          aria-expanded={expanded}
          onClick={() => setExpanded((open) => !open)}
        >
          {expanded ? PROMPT_COLLAPSE_LABEL : PROMPT_EXPAND_LABEL}
        </button>
      ) : null}
    </>
  );
}
