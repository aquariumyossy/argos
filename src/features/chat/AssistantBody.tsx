import {
  Fragment,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  ANSWER_DISCLOSURE_ATTR,
  COLLAPSE_ALL_LABEL,
  EXPAND_ALL_LABEL,
  SECTION_CLOSE_LABEL,
  SECTION_OPEN_LABEL,
  headingSections,
  matchHeading,
  planLongAnswer,
  sectionToggleName,
  type AnswerPart,
  type AnswerRegion,
  type HeadingSection,
  type SectionRegion,
} from "./answerSections";
import {
  noteIdFromArgosHref,
  parseChoiceLines,
  renderAssistantMdHtml,
  splitAssistantBlocks,
  type AssistantBlock,
} from "./assistantMd";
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

function MdHtml({
  text,
  citeNos,
  onCite,
  onOpenNote,
}: {
  text: string;
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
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
    attachResizableChatTables(rootRef.current);
  }, [html]);

  return (
    <div
      ref={rootRef}
      dangerouslySetInnerHTML={htmlProp}
      onClick={(e) => {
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

function codeCopyLabel(lang: string): string {
  const name = lang.trim();
  return name ? `${name}のコードをコピー` : "コードをコピー";
}

type CopyContext = {
  sections: readonly HeadingSection[];
  cursor: CopyCursor;
  onCopy?: (text: string) => void;
  /**
   * Headings in this block, in order. An open collapsible section passes these
   * so the body does not read the cursor the section headers already advanced.
   */
  assigned?: readonly (HeadingSection | null)[];
};

function MdWithHeadingCopy({
  text,
  citeNos,
  onCite,
  onOpenNote,
  copy,
}: {
  text: string;
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
  copy: CopyContext;
}) {
  if (!copy.onCopy) {
    return <MdHtml text={text} citeNos={citeNos} onCite={onCite} onOpenNote={onOpenNote} />;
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
  return (
    <>
      {pieces.map((piece, index) => {
        if (piece.kind === "prose") {
          if (!piece.text) return null;
          return (
            <MdHtml
              key={`p-${index}`}
              text={piece.text}
              citeNos={citeNos}
              onCite={onCite}
              onOpenNote={onOpenNote}
            />
          );
        }
        const section = copy.assigned
          ? (copy.assigned[assignedIndex++] ?? null)
          : takeSection(copy.sections, copy.cursor, piece.title, piece.level);
        const matched =
          section &&
          plainTitle(section.title) === plainTitle(piece.title) &&
          section.level === piece.level
            ? section
            : null;
        return (
          <div key={`h-${index}`} className="chat-heading-row">
            <MdHtml text={piece.line} citeNos={citeNos} onCite={onCite} onOpenNote={onOpenNote} />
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
  copy,
}: {
  block: AssistantBlock;
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
  onChoice: (text: string) => void;
  choicesDisabled?: boolean;
  onLayout?: () => void;
  copy: CopyContext;
}) {
  if (block.type === "md") {
    return (
      <MdWithHeadingCopy
        text={block.text}
        citeNos={citeNos}
        onCite={onCite}
        onOpenNote={onOpenNote}
        copy={copy}
      />
    );
  }
  if (block.type === "mermaid") {
    if (!block.closed) return <FenceFallback text={block.text} />;
    return <MermaidBlock source={block.text} onLayout={onLayout} />;
  }
  if (block.type === "choices") {
    if (!block.closed) return <FenceFallback text={block.text} />;
    const lines = parseChoiceLines(block.text);
    if (lines.length === 0) return null;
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
      </div>
    );
  }
  const code = stripHanMarks(block.text);
  if (!copy.onCopy) return <FenceFallback text={block.text} />;
  return (
    <div className="chat-code-block">
      <CopyButton label={codeCopyLabel(block.lang)} text={code} onCopy={copy.onCopy} />
      <FenceFallback text={block.text} />
    </div>
  );
}

type BlockHandlers = {
  citeNos: ReadonlySet<number>;
  onCite: (n: number) => void;
  onOpenNote?: (id: string) => void;
  onChoice: (text: string) => void;
  choicesDisabled?: boolean;
  onLayout?: () => void;
  copy: CopyContext;
};

/**
 * Take headings that are actually drawn in these parts, in order.
 * Intro runs before the section headers, but its body renders afterward, so
 * the shared cursor has to move past the title before the first section.
 */
function takeShownHeadings(
  parts: AnswerPart[],
  sections: readonly HeadingSection[],
  cursor: CopyCursor,
): HeadingSection[] {
  const taken: HeadingSection[] = [];
  for (const part of parts) {
    if (part.kind !== "prose") continue;
    for (const block of part.blocks) {
      if (block.type !== "md") continue;
      for (const line of block.text.split("\n")) {
        const heading = matchHeading(line);
        if (!heading) continue;
        const next = takeSection(sections, cursor, heading.title, heading.level);
        if (!next) return taken;
        taken.push(next);
      }
    }
  }
  return taken;
}

/** Pair heading lines in one block with the nested sections reserved for it. */
function assignBlockHeadings(
  text: string,
  pool: readonly HeadingSection[],
  at: { i: number },
): (HeadingSection | null)[] {
  const assigned: (HeadingSection | null)[] = [];
  for (const line of text.split("\n")) {
    const heading = matchHeading(line);
    if (!heading) continue;
    const next = pool[at.i];
    if (
      next &&
      plainTitle(next.title) === plainTitle(heading.title) &&
      next.level === heading.level
    ) {
      assigned.push(next);
      at.i += 1;
    } else {
      assigned.push(null);
    }
  }
  return assigned;
}

function RegionParts({
  parts,
  showProse,
  citeNos,
  onCite,
  onOpenNote,
  onChoice,
  choicesDisabled,
  onLayout,
  copy,
  nestedHeadings,
}: {
  parts: AnswerPart[];
  showProse: boolean;
  /** Headings already taken for this region. Omit to use `copy.cursor`. */
  nestedHeadings?: readonly HeadingSection[];
} & BlockHandlers) {
  const nestedAt = { i: 0 };
  return (
    <>
      {parts.map((part, index) => {
        if (part.kind === "choices") {
          return (
            <BlockView
              key={`c-${index}`}
              block={part.block}
              citeNos={citeNos}
              onCite={onCite}
              onOpenNote={onOpenNote}
              onChoice={onChoice}
              choicesDisabled={choicesDisabled}
              onLayout={onLayout}
              copy={copy}
            />
          );
        }
        if (!showProse) return null;
        return (
          <div key={`p-${index}`} className="chat-section-prose">
            {part.blocks.map((block, blockIndex) => {
              const blockCopy: CopyContext =
                nestedHeadings && block.type === "md"
                  ? {
                      sections: nestedHeadings,
                      cursor: { i: 0 },
                      onCopy: copy.onCopy,
                      assigned: assignBlockHeadings(block.text, nestedHeadings, nestedAt),
                    }
                  : copy;
              return (
                <BlockView
                  key={blockIndex}
                  block={block}
                  citeNos={citeNos}
                  onCite={onCite}
                  onOpenNote={onOpenNote}
                  onChoice={onChoice}
                  choicesDisabled={choicesDisabled}
                  onLayout={onLayout}
                  copy={blockCopy}
                />
              );
            })}
          </div>
        );
      })}
    </>
  );
}

function CollapsibleAnswer({
  regions,
  citeNos,
  onCite,
  onOpenNote,
  onChoice,
  choicesDisabled,
  onLayout,
  copy,
}: { regions: AnswerRegion[] } & BlockHandlers) {
  const sections = regions.filter((region): region is SectionRegion => region.kind === "section");
  const signature = sections.map((section) => `${section.level}\u0000${section.title}`).join("\n");
  const [stored, setStored] = useState<{
    signature: string;
    overrides: Array<boolean | undefined>;
  }>({ signature, overrides: [] });
  if (stored.signature !== signature) {
    setStored({ signature, overrides: [] });
  }
  const overrides = stored.signature === signature ? stored.overrides : [];

  const isOpen = (index: number) => {
    const value = overrides[index];
    return value === undefined ? sections[index]!.defaultOpen : value;
  };
  const allOpen = sections.every((_, index) => isOpen(index));
  const setAll = (open: boolean) => {
    setStored({ signature, overrides: sections.map(() => open) });
  };
  const toggle = (index: number) => {
    const next = sections.map((_, i) => isOpen(i));
    next[index] = !next[index];
    setStored({ signature, overrides: next });
  };

  // Rebuilt on every render, including a section toggle that does not rerender
  // AssistantBody. A cursor left at the end would remove every heading button.
  const sectionCopy: CopyContext = {
    sections: copy.sections,
    cursor: { i: 0 },
    onCopy: copy.onCopy,
  };

  let toolsPlaced = false;
  return (
    <>
      {regions.map((region, index) => {
        if (region.kind === "intro") {
          const introHeadings = sectionCopy.onCopy
            ? takeShownHeadings(region.parts, sectionCopy.sections, sectionCopy.cursor)
            : undefined;
          return (
            <RegionParts
              key={`intro-${index}`}
              parts={region.parts}
              showProse
              citeNos={citeNos}
              onCite={onCite}
              onOpenNote={onOpenNote}
              onChoice={onChoice}
              choicesDisabled={choicesDisabled}
              onLayout={onLayout}
              copy={sectionCopy}
              nestedHeadings={introHeadings}
            />
          );
        }
        const sectionIndex = sections.indexOf(region);
        const open = isOpen(sectionIndex);
        const copied = sectionCopy.onCopy
          ? takeSection(sectionCopy.sections, sectionCopy.cursor, region.title, region.level)
          : null;
        // Nested headings sit between this section and the next one in the flat
        // copy list. Take them here, before the next section header, because
        // the open body renders only after every header has been walked.
        const nested: HeadingSection[] = [];
        if (copied) {
          for (const item of headingSections(copied.markdown).slice(1)) {
            const taken = takeSection(
              sectionCopy.sections,
              sectionCopy.cursor,
              item.title,
              item.level,
            );
            if (!taken) break;
            nested.push(taken);
          }
        }
        const section = (
          <section className="chat-section">
            <div className="chat-section-head">
              <button
                type="button"
                className="chat-section-toggle"
                {...{ [ANSWER_DISCLOSURE_ATTR]: "" }}
                aria-expanded={open}
                aria-label={sectionToggleName(region.title, open)}
                onClick={() => toggle(sectionIndex)}
              >
                <span className="chat-section-title">
                  <HanMarked text={region.title} />
                </span>{" "}
                <span className="chat-section-state chat-tpl">
                  {open ? SECTION_CLOSE_LABEL : SECTION_OPEN_LABEL}
                </span>
              </button>
              {copied && sectionCopy.onCopy ? (
                <CopyButton
                  label={`${plainTitle(copied.title)}をコピー`}
                  text={copied.markdown}
                  onCopy={sectionCopy.onCopy}
                />
              ) : null}
            </div>
            <RegionParts
              parts={region.parts}
              showProse={open}
              citeNos={citeNos}
              onCite={onCite}
              onOpenNote={onOpenNote}
              onChoice={onChoice}
              choicesDisabled={choicesDisabled}
              onLayout={onLayout}
              copy={sectionCopy}
              nestedHeadings={open ? nested : undefined}
            />
          </section>
        );
        if (toolsPlaced) return <Fragment key={`sec-${index}`}>{section}</Fragment>;
        toolsPlaced = true;
        return (
          <Fragment key={`sec-${index}`}>
            <div className="chat-answer-tools">
              <button
                type="button"
                className="chat-tpl"
                {...{ [ANSWER_DISCLOSURE_ATTR]: "" }}
                onClick={() => setAll(!allOpen)}
              >
                {allOpen ? COLLAPSE_ALL_LABEL : EXPAND_ALL_LABEL}
              </button>
            </div>
            {section}
          </Fragment>
        );
      })}
    </>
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
  const plan = useMemo(
    () => planLongAnswer(marked, { streaming: !!streaming, length: shown.length }),
    [marked, shown.length, streaming],
  );
  const blocks = useMemo(
    () => (plan.collapsible ? [] : splitAssistantBlocks(marked)),
    [marked, plan.collapsible],
  );
  const copySections = useMemo(() => headingSections(shown), [shown]);
  const copy: CopyContext = { sections: copySections, cursor: { i: 0 }, onCopy };

  return (
    <div className="chat-msg-body md-body md-body--hierarchy">
      {plan.collapsible ? (
        <CollapsibleAnswer
          regions={plan.regions}
          citeNos={citeNos}
          onCite={onCite}
          onOpenNote={onOpenNote}
          onChoice={onChoice}
          choicesDisabled={choicesDisabled}
          onLayout={onLayout}
          copy={copy}
        />
      ) : (
        blocks.map((block, i) => (
          <BlockView
            key={i}
            block={block}
            citeNos={citeNos}
            onCite={onCite}
            onOpenNote={onOpenNote}
            onChoice={onChoice}
            choicesDisabled={choicesDisabled}
            onLayout={onLayout}
            copy={copy}
          />
        ))
      )}
      {showCaret ? <span className="chat-caret" /> : null}
    </div>
  );
}
