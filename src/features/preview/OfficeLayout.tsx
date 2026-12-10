import { useState } from "react";
import { collectHighlightTerms, highlightText } from "../search/highlightText";
import type { DocBlock, OfficePreview, SheetCell, TextRun } from "./officePreview";

type MarkProps = {
  query: string;
  highlightTerms?: string[];
};

type ParagraphBlock = Extract<DocBlock, { type: "paragraph" }>;

export function OfficeLayout({
  doc,
  query,
  highlightTerms,
  sheetIndex,
  onSheetIndex,
  anchorId,
  anchorText,
}: {
  doc: OfficePreview;
  query: string;
  highlightTerms?: string[];
  sheetIndex?: number;
  onSheetIndex?: (index: number) => void;
  anchorId?: string | null;
  anchorText?: string;
}) {
  if (doc.kind === "xlsx") {
    return (
      <Workbook
        doc={doc}
        query={query}
        highlightTerms={highlightTerms}
        sheetIndex={sheetIndex}
        onSheetIndex={onSheetIndex}
        anchorId={anchorId}
        anchorText={anchorText}
      />
    );
  }
  const winner = pickWinner(
    anchorId ?? "",
    anchorText ?? "",
    query,
    highlightTerms,
    paragraphBlocks(doc.blocks),
    (block) => block.runs.map((run) => run.text).join(""),
  );
  return (
    <div className="office-doc">
      {doc.notice ? <p className="preview-excerpt-note">{doc.notice}</p> : null}
      <article className="office-page">
        <Blocks
          blocks={doc.blocks}
          query={query}
          highlightTerms={highlightTerms}
          anchorId={anchorId ?? ""}
          winner={winner}
        />
      </article>
    </div>
  );
}

function textHasMark(text: string, query: string, highlightTerms?: string[]): boolean {
  const lower = text.toLowerCase();
  return collectHighlightTerms(query, highlightTerms).some(
    (term) => term.length > 0 && lower.includes(term.toLowerCase()),
  );
}

const MIN_ANCHOR_CHARS = 8;
const ANCHOR_PROBE_CHARS = 16;

function compactText(text: string): string {
  return text.replace(/\s+/g, "");
}

/**
 * Indexed Word marks from the extractor: 〔+著者: 本文〕, 〔-著者: 本文〕,
 * 〔+ 本文〕, 〔- 本文〕 (empty author), and 〔注 著者 日付: 本文〕.
 * Inserted wording stays. A bare 〔注1〕 in the body does not.
 */
function stripIndexedDocxMarkup(text: string): string {
  return text.replace(
    /〔\+ ([^〕]*)〕|〔\+([^〕]*?): ([^〕]*)〕|〔- [^〕]*〕|〔-(?:[^〕]*?): [^〕]*〕|〔注(?:[^〕]*?): [^〕]*〕/g,
    (
      all,
      bareInserted: string | undefined,
      _head: string | undefined,
      namedInserted: string | undefined,
    ) => (all.startsWith("〔+") ? (bareInserted ?? namedInserted ?? "") : ""),
  );
}

/**
 * How this layout block relates to the indexed hit.
 * A short cell must be its own line, not a piece of a longer one.
 * Longer text may be the whole block, a window inside it, or the start of it.
 */
function matchKind(
  blockText: string,
  unitText: string,
): "contained" | "contains" | "probe" | null {
  const raw = blockText.trim();
  const unit = stripIndexedDocxMarkup(unitText);
  if (!raw || !unit.trim()) return null;
  if (Array.from(raw).length < MIN_ANCHOR_CHARS) {
    const needle = compactText(raw);
    if (!needle) return null;
    const exact = unit.split(/[\n\t]/).some((part) => compactText(part) === needle);
    return exact ? "contained" : null;
  }
  const block = compactText(raw);
  const hit = compactText(unit);
  if (!block || !hit) return null;
  if (hit.includes(block)) return "contained";
  if (hit.length >= MIN_ANCHOR_CHARS && block.includes(hit)) return "contains";
  const probeLen = Math.min(ANCHOR_PROBE_CHARS, hit.length);
  if (probeLen >= MIN_ANCHOR_CHARS && block.includes(hit.slice(0, probeLen))) {
    return "probe";
  }
  return null;
}

function pickWinner<T>(
  id: string,
  unitText: string,
  query: string,
  highlightTerms: string[] | undefined,
  items: readonly T[],
  textOf: (item: T) => string,
): T | null {
  if (!id || !unitText.trim()) return null;
  let contained: T | null = null;
  let contains: T | null = null;
  let probe: T | null = null;
  for (const item of items) {
    const text = textOf(item);
    if (!textHasMark(text, query, highlightTerms)) continue;
    const kind = matchKind(text, unitText);
    if (kind === "contained" && contained == null) contained = item;
    else if (kind === "contains" && contains == null) contains = item;
    else if (kind === "probe" && probe == null) probe = item;
  }
  return contained ?? contains ?? probe;
}

function paragraphBlocks(blocks: DocBlock[]): ParagraphBlock[] {
  const out: ParagraphBlock[] = [];
  const walk = (list: DocBlock[]) => {
    for (const block of list) {
      if (block.type === "pageBreak") continue;
      if (block.type === "table") {
        for (const row of block.rows) {
          for (const cell of row.cells) walk(cell.blocks);
        }
        continue;
      }
      out.push(block);
    }
  };
  walk(blocks);
  return out;
}

function sheetCells(rows: SheetCell[][]): SheetCell[] {
  const out: SheetCell[] = [];
  for (const row of rows) {
    for (const cell of row) {
      if (!cell.covered) out.push(cell);
    }
  }
  return out;
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function termRanges(
  text: string,
  query: string,
  highlightTerms?: string[],
): Array<[number, number]> {
  const terms = collectHighlightTerms(query, highlightTerms);
  if (!text || terms.length === 0) return [];
  const re = new RegExp(terms.map(escapeRegExp).join("|"), "gi");
  const ranges: Array<[number, number]> = [];
  let match: RegExpExecArray | null;
  while ((match = re.exec(text))) {
    if (match[0].length === 0) {
      re.lastIndex += 1;
      continue;
    }
    ranges.push([match.index, match.index + match[0].length]);
  }
  return ranges;
}

function sheetCellClass(cell: SheetCell): string | undefined {
  const names = [
    cell.wrap ? "office-cell-wrap" : "",
    cell.spill ? "office-cell-spill" : "",
    cell.align && cell.align !== "left" ? `office-align-${cell.align}` : "",
    cell.color === "red" ? "office-cell-red" : "",
  ].filter(Boolean);
  return names.length ? names.join(" ") : undefined;
}

function Workbook({
  doc,
  query,
  highlightTerms,
  sheetIndex,
  onSheetIndex,
  anchorId,
  anchorText,
}: {
  doc: OfficePreview;
  query: string;
  highlightTerms?: string[];
  sheetIndex?: number;
  onSheetIndex?: (index: number) => void;
  anchorId?: string | null;
  anchorText?: string;
}) {
  const [localIndex, setLocalIndex] = useState(0);
  const index = sheetIndex ?? localIndex;
  const sheet = doc.sheets[Math.min(index, Math.max(doc.sheets.length - 1, 0))];
  const winner = pickWinner(
    anchorId ?? "",
    anchorText ?? "",
    query,
    highlightTerms,
    sheet ? sheetCells(sheet.rows) : [],
    (cell) => cell.text,
  );
  const select = (next: number) => {
    setLocalIndex(next);
    onSheetIndex?.(next);
  };
  return (
    <div className="office-book">
      {doc.notice ? <p className="preview-excerpt-note">{doc.notice}</p> : null}
      {sheet && sheet.rows.length > 0 ? (
        <div className="office-grid-scroll">
          <table className="office-grid">
            <colgroup>
              {sheet.colWidthsPx.map((px, i) => (
                <col key={i} style={{ width: `${px}px` }} />
              ))}
            </colgroup>
            <tbody>
              {sheet.rows.map((row, ri) => (
                <tr key={ri}>
                  {row.map((cell, ci) =>
                    cell.covered ? null : (
                      <td
                        key={ci}
                        colSpan={cell.colspan > 1 ? cell.colspan : undefined}
                        rowSpan={cell.rowspan > 1 ? cell.rowspan : undefined}
                        className={sheetCellClass(cell)}
                        data-preview-unit={
                          anchorId && winner === cell ? anchorId : undefined
                        }
                      >
                        {cell.text ? (
                          cell.spill ? (
                            <span className="office-spill">
                              {highlightText(cell.text, query, highlightTerms)}
                            </span>
                          ) : (
                            highlightText(cell.text, query, highlightTerms)
                          )
                        ) : (
                          "\u00a0"
                        )}
                      </td>
                    ),
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : sheet?.readError ? null : (
        <p className="preview-empty">このシートは空です</p>
      )}
      <div className="office-tabs" role="tablist" aria-label="シート">
        {doc.sheets.map((item, i) => (
          <button
            key={`${i}:${item.name}`}
            type="button"
            role="tab"
            aria-selected={i === index}
            className={i === index ? "office-tab is-active" : "office-tab"}
            onClick={() => select(i)}
          >
            {item.name}
          </button>
        ))}
      </div>
    </div>
  );
}

function Blocks({
  blocks,
  query,
  highlightTerms,
  anchorId,
  winner,
}: {
  blocks: DocBlock[];
  anchorId: string;
  winner: ParagraphBlock | null;
} & MarkProps) {
  return (
    <>
      {blocks.map((block, index) => {
        if (block.type === "pageBreak") {
          return (
            <div key={index} className="office-page-break" role="separator">
              改ページ
            </div>
          );
        }
        if (block.type === "table") {
          return (
            <table key={index} className="office-table">
              <tbody>
                {block.rows.map((row, ri) => (
                  <tr key={ri}>
                    {row.cells.map((cell, ci) => (
                      <td
                        key={ci}
                        colSpan={cell.colspan > 1 ? cell.colspan : undefined}
                        rowSpan={cell.rowspan > 1 ? cell.rowspan : undefined}
                      >
                        <Blocks
                          blocks={cell.blocks}
                          query={query}
                          highlightTerms={highlightTerms}
                          anchorId={anchorId}
                          winner={winner}
                        />
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          );
        }
        const heading =
          block.heading > 0 ? ` office-h${Math.min(block.heading, 6)}` : "";
        const align = block.align !== "left" ? ` office-align-${block.align}` : "";
        const text = block.runs.map((run) => run.text).join("");
        const ranges = termRanges(text, query, highlightTerms);
        let pos = 0;
        return (
          <p
            key={index}
            className={`office-p${heading}${align}`}
            data-preview-unit={anchorId && winner === block ? anchorId : undefined}
          >
            {block.runs.length === 0 ? (
              "\u00a0"
            ) : (
              block.runs.map((run, ri) => {
                const start = pos;
                pos += run.text.length;
                return <RunSpan key={ri} run={run} start={start} ranges={ranges} />;
              })
            )}
          </p>
        );
      })}
    </>
  );
}

function RunSpan({
  run,
  start,
  ranges,
}: {
  run: TextRun;
  start: number;
  ranges: Array<[number, number]>;
}) {
  const className = [
    run.bold ? "office-bold" : "",
    run.italic ? "office-italic" : "",
  ]
    .filter(Boolean)
    .join(" ");
  const end = start + run.text.length;
  const pieces: { text: string; mark: boolean }[] = [];
  let cursor = start;
  for (const [from, to] of ranges) {
    if (to <= cursor || from >= end) continue;
    const cutFrom = Math.max(from, cursor);
    const cutTo = Math.min(to, end);
    if (cutFrom > cursor) {
      pieces.push({ text: run.text.slice(cursor - start, cutFrom - start), mark: false });
    }
    if (cutTo > cutFrom) {
      pieces.push({ text: run.text.slice(cutFrom - start, cutTo - start), mark: true });
    }
    cursor = cutTo;
  }
  if (cursor < end && pieces.length > 0) {
    pieces.push({ text: run.text.slice(cursor - start), mark: false });
  }
  const body =
    pieces.length === 0
      ? run.text
      : pieces.map((piece, i) =>
          piece.mark ? <mark key={i}>{piece.text}</mark> : <span key={i}>{piece.text}</span>,
        );
  return (
    <span
      className={className || undefined}
      style={run.fontSizePt ? { fontSize: `${run.fontSizePt}pt` } : undefined}
    >
      {body}
    </span>
  );
}
