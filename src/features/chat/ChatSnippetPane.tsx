import type { ChatSnippet } from "./chatBlockPane";

export function ChatSnippetPane({ snippet }: { snippet: ChatSnippet }) {
  if (snippet.kind === "code") {
    return (
      <div className="chat-preview-snippet">
        <pre>
          <code>{snippet.text}</code>
        </pre>
      </div>
    );
  }
  return (
    <div
      className="chat-preview-snippet md-body"
      dangerouslySetInnerHTML={{ __html: snippet.html }}
    />
  );
}
