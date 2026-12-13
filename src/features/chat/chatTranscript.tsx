import type { ReactNode } from "react";
import {
  processSummaryLabel,
  searchDisclosureLabel,
  type ProcessEntry,
} from "./chatReadability";
import { hideFileMarkers } from "./officeCards";
import { hideNoteLinkMarker } from "./noteLinks";

export function ProcessDisclosure({
  thinkingCount,
  toolCount,
  entries,
}: {
  thinkingCount: number;
  toolCount: number;
  entries: ProcessEntry[];
}) {
  if (entries.length === 0) return null;
  return (
    <details className="chat-process">
      <summary>{processSummaryLabel(thinkingCount, toolCount)}</summary>
      <div className="chat-process-steps">
        {entries.map((entry, index) => (
          <ProcessStep key={`${entry.type}:${entry.messageId}:${index}`} entry={entry} />
        ))}
      </div>
    </details>
  );
}

function ProcessStep({ entry }: { entry: ProcessEntry }) {
  if (entry.type === "thinking") {
    return (
      <details className="chat-thinking">
        <summary>思考</summary>
        <div className="chat-thinking-body">{entry.text}</div>
      </details>
    );
  }
  if (entry.type === "calls") {
    return <p className="chat-tool-hint">{entry.names.join("、")}</p>;
  }
  if (entry.type === "aside") {
    return <p className="chat-process-aside">{entry.text}</p>;
  }
  const content = hideFileMarkers(hideNoteLinkMarker(entry.content));
  if (!content.trim()) {
    return <p className="chat-tool-hint">{entry.name}</p>;
  }
  return (
    <details className="chat-thinking">
      <summary>{entry.name} の結果</summary>
      <div className="chat-thinking-body">{content}</div>
    </details>
  );
}

export function SearchResultDisclosure({
  count,
  children,
}: {
  count: number;
  children: ReactNode;
}) {
  if (count <= 0) return null;
  return (
    <details className="chat-search-results">
      <summary>{searchDisclosureLabel(count)}</summary>
      <div className="chat-msg-cites">{children}</div>
    </details>
  );
}
