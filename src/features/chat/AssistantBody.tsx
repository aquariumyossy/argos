import {
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { headingSections, matchHeading, type HeadingSection } from "./answerSections";
import {
  noteIdFromArgosHref,
  parseChoiceLines,
  renderAssistantMdHtml,
  splitAssistantBlocks,
  type AssistantBlock,
} from "./assistantMd";
import {
  OPEN_IN_PANE_ATTR,
  OPEN_IN_PANE_LABEL,
  attachChatTableFrames,
  snippetFromOpenButton,
  type ChatSnippet,
} from "./chatBlockPane";
import { attachResizableChatTables } from "./chatTableResize";
import { hanMarkedHtml, markHanFixes, stripHanMarks, type HanFix } from "./japaneseHan";
import { sanitizeMermaidSource } from "./mermaidSanitize";

type MermaidApi = {
  initialize: (opts: Record<string, unknown>) => void;
  render: (
    id: string,
    source: string,
  ) => Promise<{ svg: string }>;
};

let mermaidLoader: Promise<MermaidApi> | null = null;
let mermaidSeq = 0;

function loadMermaid(): Promise<MermaidApi> {
  if (!mermaidLoader) {
    mermaidLoader = import("mermaid").then((mod) => mod.default as unknown as MermaidApi);
  }
  return mermaidLoader;
}

function mermaidInitOpts(el: HTMLElement | null): Record<string, unknown> {
  const from = el?.closest(".chat") ?? el;
  const cs = from ? getComputedStyle(from) : null;
  const fontSize =
    cs?.fontSize && cs.fontSize !== "0px" ? cs.fontSize : "14px";
  return {
    startOnLoad: false,
    securityLevel: "strict",
    theme: "neutral",
    themeVariables: {
      fontSize,
      fontFamily: cs?.fontFamily || "var(--font-ui)",
    },
    flowchart: {
      htmlLabels: false,
      useMaxWidth: false,
      nodeSpacing: 28,
      rankSpacing: 80,
    },
  };
}

function MermaidBlock({
  source,
  onLayout,
}: {
  source: string;
  onLayout?: () => void;
}) {
  const [mode, setMode] = useState<"diagram" | "source">("diagram");
  const [error, setError] = useState<string | null>(null);
  const hostRef = useRef<HTMLDivElement>(null);

  const renderSource = useMemo(() => sanitizeMermaidSource(stripHanMarks(source)), [source]);

  useEffect(() => {
    if (mode !== "diagram") return;
    const id = `argosMmd${++mermaidSeq}`;
    let cancelled = false;
    setError(null);
    void loadMermaid()
      .then(async (api) => {
        api.initialize(mermaidInitOpts(hostRef.current));
        const { svg } = await api.render(id, renderSource);
        if (cancelled || !hostRef.current) return;
        hostRef.current.innerHTML = svg;
        onLayout?.();
      })
      .catch((e) => {
        document.getElementById(id)?.remove();
        document.getElementById(`d${id}`)?.remove();
        if (cancelled) return;
        setError(e instanceof Error ? e.message : String(e));
        setMode("source");
        if (hostRef.current) hostRef.current.innerHTML = "";
      });
    return () => {
      cancelled = true;
      if (hostRef.current) hostRef.current.innerHTML = "";
      document.getElementById(id)?.remove();
      document.getElementById(`d${id}`)?.remove();
    };
  }, [renderSource, mode, onLayout]);

  return (
    <div className="chat-mermaid">
      <div className="chat-mermaid-toolbar">
        <button
          type="button"
          className={mode === "diagram" ? "chat-tpl is-active" : "chat-tpl"}
          onClick={() => {
            setError(null);
            setMode("diagram");
          }}
        >
          図
        </button>
        <button
          type="button"
          className={mode === "source" ? "chat-tpl is-active" : "chat-tpl"}
          onClick={() => setMode("source")}
        >
          ソース
        </button>
      </div>
      {mode === "source" || error ? (
        <div className="chat-mermaid-view">
          {error ? <p className="chat-mermaid-error">{error}</p> : null}
          <pre>
            <code>
              <HanMarked text={source} />
            </code>
          </pre>
        </div>
      ) : (
        <div className="chat-mermaid-view" ref={hostRef} />
      )}
    </div>
  );
}

function caretHost(root: HTMLElement): HTMLElement | null {
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      const parent = node.parentElement;
      if (!parent || parent.closest(".chat-caret")) return NodeFilter.FILTER_REJECT;
      return node.textContent?.trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
    },
  });
  let last: Node | null = null;
  while (walker.nextNode()) last = walker.currentNode;
  const parent = last?.parentElement;
  if (parent && parent !== root) return parent;
  const fallback = root.querySelector("h1, h2, h3, h4, h5, h6, p, li, pre");
  return fallback instanceof HTMLElement ? fallback : null;
}

function placeAnswerCaret(root: HTMLElement | null, show: boolean): void {
  if (!root) return;
  for (const node of Array.from(root.querySelectorAll(".chat-caret"))) node.remove();
  if (!show) return;
  const host = caretHost(root);
  if (!host) return;
  const caret = root.ownerDocument.createElement("span");
  caret.className = "chat-caret";
  host.appendChild(caret);
}

function pieceHasVisibleText(piece: { kind: "prose"; text: string } | { kind: "heading" }): boolean {
  return piece.kind === "heading" || piece.text.trim() !== "";
}

function MdHtml({
  text,
  citeNos,
  onCite,
  onOpenNote,
  onOpenInPane,
  showCaret,
}: {
  text: string;
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
  onOpenInPane?: (snippet: ChatSnippet) => void;
  showCaret?: boolean;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const citeKey = [...citeNos].sort((a, b) => a - b).join(",");
  const html = useMemo(() => {
    const set = new Set(
      citeKey
        .split(",")
        .filter(Boolean)
        .map((s) => Number(s)),
    );
    return hanMarkedHtml(renderAssistantMdHtml(text, set));
  }, [text, citeKey]);
  // React 19 compares dangerouslySetInnerHTML by object identity. A fresh
  // `{ __html }` on each Chat re-render (draft, dialog, preview focus)
  // resets innerHTML and wipes colgroup widths → equal columns.
  const htmlProp = useMemo(() => ({ __html: html }), [html]);

  useLayoutEffect(() => {
    if (onOpenInPane) attachChatTableFrames(rootRef.current);
    attachResizableChatTables(rootRef.current);
    placeAnswerCaret(rootRef.current, !!showCaret);
  }, [html, onOpenInPane, showCaret]);

  return (
    <div
      ref={rootRef}
      dangerouslySetInnerHTML={htmlProp}
      onClick={(e) => {
        const open = (e.target as HTMLElement).closest(`button[${OPEN_IN_PANE_ATTR}]`);
        if (open instanceof HTMLButtonElement) {
          e.preventDefault();
          const snippet = snippetFromOpenButton(open);
          if (snippet) onOpenInPane?.(snippet);
          return;
        }
        const note = (e.target as HTMLElement).closest("button.md-note-link");
        if (note instanceof HTMLButtonElement) {
          e.preventDefault();
          const id = noteIdFromArgosHref(`argos://note/${note.dataset.argosNote ?? ""}`);
          if (id) onOpenNote?.(id);
          return;
        }
        const btn = (e.target as HTMLElement).closest("button.md-cite");
        if (!(btn instanceof HTMLButtonElement)) return;
        const n = Number(btn.dataset.cite);
        if (Number.isFinite(n) && n > 0) onCite(n);
      }}
    />
  );
}

function HanMarked({ text }: { text: string }) {
  const parts: ReactNode[] = [];
  const re = /\uE000([^\uE001]*)\uE001/g;
  let last = 0;
  let match: RegExpExecArray | null;
  let key = 0;
  while ((match = re.exec(text))) {
    if (match.index > last) parts.push(text.slice(last, match.index));
    parts.push(
      <span key={key} className="chat-han-fix">
        {match[1]}
      </span>,
    );
    key += 1;
    last = match.index + match[0].length;
  }
  if (!parts.length) return <>{text}</>;
  if (last < text.length) parts.push(text.slice(last));
  return <>{parts}</>;
}

function FenceFallback({ text }: { text: string }) {
  return (
    <pre>
      <code>
        <HanMarked text={text} />
      </code>
    </pre>
  );
}

function plainTitle(title: string): string {
  return title.replace(/\uE000([^\uE001]*)\uE001/g, "$1").trim();
}

type CopyCursor = { i: number };

function takeSection(
  sections: readonly HeadingSection[],
  cursor: CopyCursor,
  title: string,
  level: number,
): HeadingSection | null {
  const next = sections[cursor.i];
  if (!next) return null;
  if (plainTitle(next.title) !== plainTitle(title) || next.level !== level) return null;
  cursor.i += 1;
  return next;
}

function CopyButton({
  label,
  text,
  onCopy,
}: {
  label: string;
  text: string;
  onCopy: (text: string) => void;
}) {
  return (
    <button
      type="button"
      className="chat-tpl chat-inline-copy"
      aria-label={label}
      onClick={() => onCopy(text)}
    >
      コピー
    </button>
  );
}

function OpenInPaneButton({ onClick }: { onClick: () => void }) {
  return (
    <button type="button" className="chat-tpl chat-open-pane" onClick={onClick}>
      {OPEN_IN_PANE_LABEL}
    </button>
  );
}

function codeCopyLabel(lang: string): string {
  const name = lang.trim();
  return name ? `${name}のコードをコピー` : "コードをコピー";
}

type CopyContext = {
  onCopy?: (text: string) => void;
  assigned?: readonly (HeadingSection | null)[];
};

function assignHeadingCopies(
  blocks: readonly AssistantBlock[],
  sections: readonly HeadingSection[],
): Array<readonly (HeadingSection | null)[] | undefined> {
  const cursor: CopyCursor = { i: 0 };
  return blocks.map((block) => {
    if (block.type !== "md") return undefined;
    const assigned: Array<HeadingSection | null> = [];
    for (const line of block.text.split("\n")) {
      const heading = matchHeading(line);
      if (!heading) continue;
      assigned.push(takeSection(sections, cursor, heading.title, heading.level));
    }
    return assigned;
  });
}

function MdWithHeadingCopy({
  text,
  citeNos,
  onCite,
  onOpenNote,
  onOpenInPane,
  copy,
  showCaret,
}: {
  text: string;
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
  onOpenInPane?: (snippet: ChatSnippet) => void;
  copy: CopyContext;
  showCaret?: boolean;
}) {
  if (!copy.onCopy) {
    return (
      <MdHtml
        text={text}
        citeNos={citeNos}
        onCite={onCite}
        onOpenNote={onOpenNote}
        onOpenInPane={onOpenInPane}
        showCaret={showCaret}
      />
    );
  }
  const lines = text.split("\n");
  const pieces: Array<
    | { kind: "prose"; text: string }
    | { kind: "heading"; line: string; title: string; level: number }
  > = [];
  let prose: string[] = [];
  const flush = () => {
    if (prose.length === 0) return;
    pieces.push({ kind: "prose", text: prose.join("\n") });
    prose = [];
  };
  for (const line of lines) {
    const heading = matchHeading(line);
    if (heading) {
      flush();
      pieces.push({ kind: "heading", line, title: heading.title, level: heading.level });
      continue;
    }
    prose.push(line);
  }
  flush();
  let assignedIndex = 0;
  let lastVisible = -1;
  pieces.forEach((piece, index) => {
    if (pieceHasVisibleText(piece)) lastVisible = index;
  });
  return (
    <>
      {pieces.map((piece, index) => {
        const caretHere = !!showCaret && index === lastVisible;
        if (piece.kind === "prose") {
          if (!piece.text.trim()) return null;
          return (
            <MdHtml
              key={`p-${index}`}
              text={piece.text}
              citeNos={citeNos}
              onCite={onCite}
              onOpenNote={onOpenNote}
              onOpenInPane={onOpenInPane}
              showCaret={caretHere}
            />
          );
        }
        const section = copy.assigned?.[assignedIndex++] ?? null;
        const matched =
          section &&
          plainTitle(section.title) === plainTitle(piece.title) &&
          section.level === piece.level
            ? section
            : null;
        return (
          <div key={`h-${index}`} className="chat-heading-row">
            <MdHtml
              text={piece.line}
              citeNos={citeNos}
              onCite={onCite}
              onOpenNote={onOpenNote}
              onOpenInPane={onOpenInPane}
              showCaret={caretHere}
            />
            {matched ? (
              <CopyButton
                label={`${plainTitle(matched.title)}をコピー`}
                text={matched.markdown}
                onCopy={copy.onCopy!}
              />
            ) : null}
          </div>
        );
      })}
    </>
  );
}

function BlockView({
  block,
  citeNos,
  onCite,
  onOpenNote,
  onChoice,
  choicesDisabled,
  onLayout,
  onOpenInPane,
  copy,
  showCaret,
}: {
  block: AssistantBlock;
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
  onChoice: (text: string) => void;
  choicesDisabled?: boolean;
  onLayout?: () => void;
  onOpenInPane?: (snippet: ChatSnippet) => void;
  copy: CopyContext;
  showCaret?: boolean;
}) {
  if (block.type === "md") {
    return (
      <MdWithHeadingCopy
        text={block.text}
        citeNos={citeNos}
        onCite={onCite}
        onOpenNote={onOpenNote}
        onOpenInPane={onOpenInPane}
        copy={copy}
        showCaret={showCaret}
      />
    );
  }
  if (block.type === "mermaid") {
    const diagram = !block.closed ? (
      <FenceFallback text={block.text} />
    ) : (
      <MermaidBlock source={block.text} onLayout={onLayout} />
    );
    return (
      <>
        {diagram}
        {showCaret ? <span className="chat-caret" /> : null}
      </>
    );
  }
  if (block.type === "choices") {
    if (!block.closed) {
      return (
        <>
          <FenceFallback text={block.text} />
          {showCaret ? <span className="chat-caret" /> : null}
        </>
      );
    }
    const lines = parseChoiceLines(block.text);
    if (lines.length === 0) return showCaret ? <span className="chat-caret" /> : null;
    return (
      <div className="chat-choices">
        {lines.map((line, i) => (
          <button
            key={`${i}:${stripHanMarks(line)}`}
            type="button"
            className="chat-choice"
            disabled={choicesDisabled}
            onClick={() => onChoice(stripHanMarks(line))}
          >
            <span className="chat-choice-label">
              <HanMarked text={line} />
            </span>
            <span className="chat-choice-chevron" aria-hidden="true">
              ›
            </span>
          </button>
        ))}
        {showCaret ? <span className="chat-caret" /> : null}
      </div>
    );
  }
  const code = stripHanMarks(block.text);
  const showToolbar = Boolean(onOpenInPane || copy.onCopy);
  return (
    <div className="chat-block-frame chat-code-block">
      {showToolbar ? (
        <div className="chat-block-toolbar">
          {onOpenInPane ? (
            <OpenInPaneButton
              onClick={() => onOpenInPane({ kind: "code", text: code, lang: block.lang })}
            />
          ) : null}
          {copy.onCopy ? (
            <CopyButton label={codeCopyLabel(block.lang)} text={code} onCopy={copy.onCopy} />
          ) : null}
        </div>
      ) : null}
      <FenceFallback text={block.text} />
      {showCaret ? <span className="chat-caret" /> : null}
    </div>
  );
}

export function AssistantBody({
  text,
  citeNos,
  onCite,
  onOpenNote,
  onChoice,
  choicesDisabled,
  streaming,
  showCaret,
  onLayout,
  hanFixes,
  onCopy,
  onOpenInPane,
}: {
  text: string;
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
  onChoice: (text: string) => void;
  choicesDisabled?: boolean;
  streaming?: boolean;
  showCaret?: boolean;
  onLayout?: () => void;
  hanFixes?: HanFix[];
  onCopy?: (text: string) => void;
  onOpenInPane?: (snippet: ChatSnippet) => void;
}) {
  const [shown, setShown] = useState(text);

  useEffect(() => {
    if (!streaming) {
      setShown(text);
      return;
    }
    const t = window.setTimeout(() => setShown(text), 50);
    return () => window.clearTimeout(t);
  }, [text, streaming]);

  const fixKey = (hanFixes ?? [])
    .map((fix) => `${fix.at}\u0000${fix.from}\u0000${fix.to}`)
    .join("\n");
  const marked = useMemo(
    () => markHanFixes(shown, hanFixes),
    // The parent builds a fresh fixes array on each chat render. Key on the
    // positions so an unchanged reply does not rebuild the markdown HTML.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [shown, fixKey],
  );
  const blocks = useMemo(() => splitAssistantBlocks(marked), [marked]);
  const copySections = useMemo(() => headingSections(shown), [shown]);
  const headingAssign = useMemo(
    () => assignHeadingCopies(blocks, copySections),
    [blocks, copySections],
  );

  return (
    <div className="chat-msg-body md-body md-body--hierarchy">
      {blocks.map((block, i) => (
        <BlockView
          key={i}
          block={block}
          citeNos={citeNos}
          onCite={onCite}
          onOpenNote={onOpenNote}
          onChoice={onChoice}
          choicesDisabled={choicesDisabled}
          onLayout={onLayout}
          onOpenInPane={onOpenInPane}
          copy={{ onCopy, assigned: headingAssign[i] }}
          showCaret={!!showCaret && i === blocks.length - 1}
        />
      ))}
      {showCaret && blocks.length === 0 ? <span className="chat-caret" /> : null}
    </div>
  );
}
