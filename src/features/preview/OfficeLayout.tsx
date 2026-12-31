import { useState, type CSSProperties } from "react";
import { collectHighlightTerms, highlightText } from "../search/highlightText";
import type {
  BorderEdge,
  CellStyle,
  DocBlock,
  DocPage,
  OfficePreview,
  SheetCell,
  TextRun,
} from "./officePreview";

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
  const pages = doc.pages ?? [];
  const story = pages.length > 0 ? blocksOnPages(doc) : doc.blocks;
  const winner = pickWinner(
    anchorId ?? "",
    anchorText ?? "",
    query,
    highlightTerms,
    paragraphBlocks(story),
    (block) => block.runs.map((run) => run.text).join(""),
  );
  return (
    <div className="office-doc">
      {doc.notice ? <p className="preview-excerpt-note">{doc.notice}</p> : null}
      {pages.length > 0 ? (
        <div className="office-sheet-stack">
          {pages.map((page, index) => (
            <article key={index} className="office-page" style={wordPageStyle(page)}>
              <Blocks
                blocks={pageBlocks(doc, page)}
                query={query}
                highlightTerms={highlightTerms}
                anchorId={anchorId ?? ""}
                winner={winner}
              />
            </article>
          ))}
        </div>
      ) : (
        <article className="office-page">
          <Blocks
            blocks={doc.blocks}
            query={query}
            highlightTerms={highlightTerms}
            anchorId={anchorId ?? ""}
            winner={winner}
          />
        </article>
      )}
    </div>
  );
}

function pageBlocks(doc: OfficePreview, page: DocPage): DocBlock[] {
  const out: DocBlock[] = [];
  for (const index of page.blockIndices) {
    const block = doc.blocks[index];
    if (block) out.push(block);
  }
  return out;
}

function blocksOnPages(doc: OfficePreview): DocBlock[] {
  const out: DocBlock[] = [];
  for (const page of doc.pages ?? []) out.push(...pageBlocks(doc, page));
  return out;
}

function wordPageStyle(page: DocPage): CSSProperties {
  return {
    width: page.widthPx,
    minHeight: page.heightPx,
    paddingTop: page.marginTopPx,
    paddingRight: page.marginRightPx,
    paddingBottom: page.marginBottomPx,
    paddingLeft: page.marginLeftPx,
    boxSizing: "border-box",
    maxWidth: "none",
  };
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

function cellLook(styles: CellStyle[] | undefined, cell: SheetCell): CellStyle | undefined {
  if (cell.style == null || !styles) return undefined;
  return styles[cell.style];
}

function sheetCellClass(cell: SheetCell, look: CellStyle | undefined): string | undefined {
  const names = [
    cell.wrap ? "office-cell-wrap" : "",
    cell.spill ? "office-cell-spill" : "",
    cell.align && cell.align !== "left" ? `office-align-${cell.align}` : "",
    cell.color === "red" ? "office-cell-red" : "",
    look?.bold ? "office-bold" : "",
    look?.italic ? "office-italic" : "",
    look?.underline ? "office-underline" : "",
  ].filter(Boolean);
  return names.length ? names.join(" ") : undefined;
}

function rowSpanHeight(
  heights: number[] | undefined,
  start: number,
  span: number,
): number | undefined {
  if (!heights || heights.length === 0) return undefined;
  let sum = 0;
  for (let i = 0; i < span; i += 1) {
    const value = heights[start + i];
    if (value == null) return undefined;
    sum += value;
  }
  return sum;
}

function borderLine(edge: BorderEdge | undefined): string | undefined {
  if (!edge || !(edge.weight > 0)) return undefined;
  const kind =
    edge.style === "dotted" || edge.style === "dashed" || edge.style === "double"
      ? edge.style
      : "solid";
  const color = edge.color && /^#[0-9A-Fa-f]{6}$/.test(edge.color) ? edge.color : "#000000";
  return `${edge.weight}px ${kind} ${color}`;
}

function sheetCellStyle(
  cell: SheetCell,
  look: CellStyle | undefined,
  heights: number[] | undefined,
  row: number,
): CSSProperties | undefined {
  const style: CSSProperties = {};
  const span = cell.rowspan > 1 ? cell.rowspan : 1;
  const height = rowSpanHeight(heights, row, span);
  if (height != null) {
    if (cell.wrap) style.minHeight = `${height}px`;
    else style.height = `${height}px`;
  }
  if (look?.fill && /^#[0-9A-Fa-f]{6}$/.test(look.fill)) {
    style.backgroundColor = look.fill;
  }
  if (cell.color !== "red" && look?.fontColor && /^#[0-9A-Fa-f]{6}$/.test(look.fontColor)) {
    style.color = look.fontColor;
  }
  if (look?.fontSizePt && look.fontSizePt > 0) {
    style.fontSize = `${look.fontSizePt}pt`;
  }
  if (look?.fontFamily) {
    style.fontFamily = fontStack(look.fontFamily);
  }
  if (cell.valign === "top") style.verticalAlign = "top";
  if (cell.valign === "center") style.verticalAlign = "middle";
  if (cell.valign === "bottom") style.verticalAlign = "bottom";
  const border = look?.border;
  if (border) {
    const top = borderLine(border.top);
    const right = borderLine(border.right);
    const bottom = borderLine(border.bottom);
    const left = borderLine(border.left);
    if (top) style.borderTop = top;
    if (right) style.borderRight = right;
    if (bottom) style.borderBottom = bottom;
    if (left) style.borderLeft = left;
  }
  return Object.keys(style).length ? style : undefined;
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
                <tr
                  key={ri}
                  style={
                    sheet.rowHeightsPx?.[ri] != null
                      ? { height: `${sheet.rowHeightsPx[ri]}px` }
                      : undefined
                  }
                >
                  {row.map((cell, ci) => {
                    if (cell.covered) return null;
                    const look = cellLook(sheet.styles, cell);
                    return (
                      <td
                        key={ci}
                        colSpan={cell.colspan > 1 ? cell.colspan : undefined}
                        rowSpan={cell.rowspan > 1 ? cell.rowspan : undefined}
                        className={sheetCellClass(cell, look)}
                        style={sheetCellStyle(cell, look, sheet.rowHeightsPx, ri)}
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
                    );
                  })}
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
            <table
              key={index}
              className={block.borders === false ? "office-table office-table-plain" : "office-table"}
            >
              {block.colWidthsPx && block.colWidthsPx.length > 0 ? (
                <colgroup>
                  {block.colWidthsPx.map((px, i) => (
                    <col key={i} style={{ width: `${px}px` }} />
                  ))}
                </colgroup>
              ) : null}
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
            style={paragraphIndentStyle(block)}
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

function paragraphIndentStyle(block: ParagraphBlock): CSSProperties | undefined {
  const style: CSSProperties = {};
  if (block.indentLeftPx) style.marginLeft = clampIndentCss(block.indentLeftPx);
  if (block.indentRightPx) style.marginRight = clampIndentCss(block.indentRightPx);
  if (block.textIndentPx) style.textIndent = clampIndentCss(block.textIndentPx);
  return Object.keys(style).length ? style : undefined;
}

/** Keep a paragraph indent inside the page or table cell that contains it. */
function clampIndentCss(px: number): string {
  return px >= 0 ? `min(${px}px, 100%)` : `max(${px}px, -100%)`;
}

function fontStack(name: string): string {
  const safe = name.replace(/["<>]/g, "");
  if (safe.includes("明朝") || /mincho/i.test(safe)) {
    return `"${safe}", "Yu Mincho", "YuMincho", serif`;
  }
  if (safe.includes("ゴシック") || /gothic/i.test(safe) || safe.includes("メイリオ")) {
    return `"${safe}", "Yu Gothic", "YuGothic", "Meiryo", sans-serif`;
  }
  return `"${safe}", "Yu Mincho", "Yu Gothic", sans-serif`;
}

function runStyle(run: TextRun): CSSProperties | undefined {
  const style: CSSProperties = {};
  if (run.fontSizePt) style.fontSize = `${run.fontSizePt}pt`;
  if (run.fontFamily) style.fontFamily = fontStack(run.fontFamily);
  return Object.keys(style).length ? style : undefined;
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
    run.underline ? "office-underline" : "",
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
      style={runStyle(run)}
    >
      {body}
    </span>
  );
}
