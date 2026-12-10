import { useState } from "react";
import { highlightText } from "../search/highlightText";
import type { DocBlock, OfficePreview, TextRun } from "./officePreview";

type MarkProps = {
  query: string;
  highlightTerms?: string[];
};

export function OfficeLayout({
  doc,
  query,
  highlightTerms,
}: {
  doc: OfficePreview;
  query: string;
  highlightTerms?: string[];
}) {
  if (doc.kind === "xlsx") {
    return <Workbook doc={doc} query={query} highlightTerms={highlightTerms} />;
  }
  return (
    <div className="office-doc">
      {doc.notice ? <p className="preview-excerpt-note">{doc.notice}</p> : null}
      <article className="office-page">
        <Blocks blocks={doc.blocks} query={query} highlightTerms={highlightTerms} />
      </article>
    </div>
  );
}

function Workbook({
  doc,
  query,
  highlightTerms,
}: {
  doc: OfficePreview;
  query: string;
  highlightTerms?: string[];
}) {
  const [index, setIndex] = useState(0);
  const sheet = doc.sheets[Math.min(index, Math.max(doc.sheets.length - 1, 0))];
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
                      >
                        {cell.text
                          ? highlightText(cell.text, query, highlightTerms)
                          : "\u00a0"}
                      </td>
                    ),
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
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
            onClick={() => setIndex(i)}
          >
            {item.name}
          </button>
        ))}
      </div>
    </div>
  );
}

function Blocks({ blocks, query, highlightTerms }: { blocks: DocBlock[] } & MarkProps) {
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
        return (
          <p key={index} className={`office-p${heading}${align}`}>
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
