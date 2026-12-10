import { useState } from "react";
import { collectHighlightTerms, highlightText } from "../search/highlightText";
import type { DocBlock, OfficePreview, SheetCell, TextRun } from "./officePreview";

type MarkProps = {
  query: string;
  highlightTerms?: string[];
};

type Anchor = { id: string; text: string; taken: boolean };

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
  const anchor: Anchor = {
    id: anchorId ?? "",
    text: anchorText ?? "",
    taken: false,
  };
  if (doc.kind === "xlsx") {
    return (
      <Workbook
        doc={doc}
        query={query}
        highlightTerms={highlightTerms}
        sheetIndex={sheetIndex}
        onSheetIndex={onSheetIndex}
        anchor={anchor}
      />
    );
  }
  return (
    <div className="office-doc">
      {doc.notice ? <p className="preview-excerpt-note">{doc.notice}</p> : null}
      <article className="office-page">
        <Blocks
          blocks={doc.blocks}
          query={query}
          highlightTerms={highlightTerms}
          anchor={anchor}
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

function textMatchesUnit(needle: string, unitText: string): boolean {
  // A short cell is only this hit when it is its own line or column, not a piece of a longer one.
  if (Array.from(needle).length < 8) {
    return unitText
      .split(/[\n\t]/)
      .some((part) => part.trim() === needle);
  }
  return unitText.includes(needle);
}

function claimAnchor(
  anchor: Anchor,
  text: string,
  query: string,
  highlightTerms?: string[],
): string | undefined {
  if (anchor.taken || !anchor.id || !anchor.text) return undefined;
  const needle = text.trim();
  if (!needle || !textHasMark(needle, query, highlightTerms)) return undefined;
  if (!textMatchesUnit(needle, anchor.text)) return undefined;
  anchor.taken = true;
  return anchor.id;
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
  anchor,
}: {
  doc: OfficePreview;
  query: string;
  highlightTerms?: string[];
  sheetIndex?: number;
  onSheetIndex?: (index: number) => void;
  anchor: Anchor;
}) {
  const [localIndex, setLocalIndex] = useState(0);
  const index = sheetIndex ?? localIndex;
  const sheet = doc.sheets[Math.min(index, Math.max(doc.sheets.length - 1, 0))];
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
                        data-preview-unit={claimAnchor(
                          anchor,
                          cell.text,
                          query,
                          highlightTerms,
                        )}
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
  anchor,
}: { blocks: DocBlock[]; anchor: Anchor } & MarkProps) {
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
                          anchor={anchor}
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
        return (
          <p
            key={index}
            className={`office-p${heading}${align}`}
            data-preview-unit={claimAnchor(anchor, text, query, highlightTerms)}
          >
            {block.runs.length === 0 ? (
              "\u00a0"
            ) : (
              block.runs.map((run, ri) => (
                <RunSpan
                  key={ri}
                  run={run}
                  query={query}
                  highlightTerms={highlightTerms}
                />
              ))
            )}
          </p>
        );
      })}
    </>
  );
}

function RunSpan({
  run,
  query,
  highlightTerms,
}: { run: TextRun } & MarkProps) {
  const className = [
    run.bold ? "office-bold" : "",
    run.italic ? "office-italic" : "",
  ]
    .filter(Boolean)
    .join(" ");
  return (
    <span
      className={className || undefined}
      style={run.fontSizePt ? { fontSize: `${run.fontSizePt}pt` } : undefined}
    >
      {highlightText(run.text, query, highlightTerms)}
    </span>
  );
}
