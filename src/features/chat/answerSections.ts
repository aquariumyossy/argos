/** Heading helpers for copy buttons on a finished assistant answer. */

const FENCE_OPEN = /^([ \t]*)(`{3,}|~{3,})(.*)$/;

function isFenceClose(line: string, indent: string, marker: string): boolean {
  const m = line.match(/^([ \t]*)([`~]+)[ \t]*$/);
  if (!m) return false;
  if (m[1] !== indent) return false;
  if (m[2][0] !== marker[0]) return false;
  return m[2].length >= marker.length;
}

function isChoicesOpenTag(line: string): boolean {
  return /^\s*<choices>\s*$/i.test(line);
}

function isChoicesCloseTag(line: string): boolean {
  return /^\s*<\/choices>\s*$/i.test(line);
}

function headingTitle(raw: string): string {
  const withoutClose = raw.replace(/\s+#+\s*$/, "").trim();
  const unlinked = withoutClose
    .replace(/!\[[^\]]*]\([^)]*\)/g, "")
    .replace(/\[([^\]]+)]\([^)]*\)/g, "$1");
  return unlinked.replace(/[*_~`]/g, "").trim();
}

export function matchHeading(line: string): { level: number; title: string } | null {
  const m = /^( {0,3})(#{1,6})[ \t]+(.*)$/.exec(line);
  if (!m) return null;
  const title = headingTitle(m[3] ?? "");
  if (!title) return null;
  return { level: (m[2] ?? "#").length, title };
}

type HeadingHit = { index: number; level: number; title: string };

/**
 * Headings inside ``` / ~~~ fences (including mermaid and choices) and
 * `<choices>` blocks are not section breaks. Same fence close rule as
 * `splitAssistantBlocks`.
 */
function headingHits(lines: string[]): HeadingHit[] {
  const hits: HeadingHit[] = [];
  let fence: { indent: string; marker: string } | null = null;
  let inChoices = false;
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i] ?? "";
    if (fence) {
      if (isFenceClose(line, fence.indent, fence.marker)) fence = null;
      continue;
    }
    if (inChoices) {
      if (isChoicesCloseTag(line) || isFenceClose(line, "", "```")) inChoices = false;
      continue;
    }
    if (isChoicesOpenTag(line)) {
      inChoices = true;
      continue;
    }
    const open = FENCE_OPEN.exec(line);
    if (open) {
      fence = { indent: open[1] ?? "", marker: open[2] ?? "```" };
      continue;
    }
    const heading = matchHeading(line);
    if (heading) hits.push({ index: i, level: heading.level, title: heading.title });
  }
  return hits;
}

export type HeadingSection = {
  title: string;
  level: number;
  /** Heading line through the line before the next same-or-higher heading. */
  markdown: string;
};

/**
 * One copyable section per ATX heading outside fences.
 * A section runs until the next heading of the same or shallower level,
 * so a parent copy includes its subsections and each subsection can be copied alone.
 */
export function headingSections(markdown: string): HeadingSection[] {
  const text = markdown
    .replace(/\r\n/g, "\n")
    .replace(/\uE000([^\uE001]*)\uE001/g, "$1");
  const lines = text.split("\n");
  const hits = headingHits(lines);
  return hits.map((hit, index) => {
    let end = lines.length;
    for (let next = index + 1; next < hits.length; next += 1) {
      const later = hits[next];
      if (later && later.level <= hit.level) {
        end = later.index;
        break;
      }
    }
    return {
      title: hit.title,
      level: hit.level,
      markdown: lines.slice(hit.index, end).join("\n").trimEnd(),
    };
  });
}
