/** Tables and fenced code can open enlarged in the chat right pane. */

export const OPEN_IN_PANE_LABEL = "右ペインで開く";
export const OPEN_IN_PANE_ATTR = "data-open-in-pane";

export type ChatSnippet =
  | { kind: "table"; html: string }
  | { kind: "code"; text: string; lang: string };

export function snippetTitle(snippet: ChatSnippet): string {
  if (snippet.kind === "table") return "表";
  const lang = snippet.lang.trim();
  return lang ? `${lang}のコード` : "コード";
}

function tableHtmlForPane(table: HTMLTableElement): string {
  const clone = table.cloneNode(true) as HTMLTableElement;
  clone.querySelectorAll(".md-col-resizer").forEach((node) => node.remove());
  clone.removeAttribute("data-md-resize-ready");
  return clone.outerHTML;
}

/** Wrap each rendered data table in a frame with the open-in-pane button. */
export function attachChatTableFrames(root: HTMLElement | null): void {
  if (!root) return;
  for (const wrap of Array.from(root.querySelectorAll<HTMLElement>(".md-table-wrap"))) {
    if (wrap.closest(".chat-table-frame")) continue;
    const table = wrap.querySelector("table");
    if (!table) continue;
    const frame = root.ownerDocument.createElement("div");
    frame.className = "chat-block-frame chat-table-frame";
    const bar = root.ownerDocument.createElement("div");
    bar.className = "chat-block-toolbar";
    const button = root.ownerDocument.createElement("button");
    button.type = "button";
    button.className = "chat-tpl chat-open-pane";
    button.setAttribute(OPEN_IN_PANE_ATTR, "table");
    button.textContent = OPEN_IN_PANE_LABEL;
    bar.appendChild(button);
    wrap.replaceWith(frame);
    frame.appendChild(bar);
    frame.appendChild(wrap);
  }
}

export function snippetFromOpenButton(button: Element): ChatSnippet | null {
  const frame = button.closest(".chat-table-frame");
  const table = frame?.querySelector("table");
  if (!(table instanceof HTMLTableElement)) return null;
  return { kind: "table", html: tableHtmlForPane(table) };
}
