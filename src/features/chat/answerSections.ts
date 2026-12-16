import { splitAssistantBlocks, type AssistantBlock } from "./assistantMd";

/** Completed answers at least this long can collapse extra heading sections. */
export const LONG_ANSWER_MIN_CHARS = 400;

export const EXPAND_ALL_LABEL = "すべて開く";
export const COLLAPSE_ALL_LABEL = "すべてたたむ";
export const SECTION_OPEN_LABEL = "開く";
export const SECTION_CLOSE_LABEL = "たたむ";

export type AnswerPart =
  | { kind: "prose"; blocks: AssistantBlock[] }
  | { kind: "choices"; block: Extract<AssistantBlock, { type: "choices" }> };

export type IntroRegion = { kind: "intro"; parts: AnswerPart[] };

export type SectionRegion = {
  kind: "section";
  title: string;
  level: number;
  /** Open without a click. The opening conclusion stays visible. */
  defaultOpen: boolean;
  parts: AnswerPart[];
};

export type AnswerRegion = IntroRegion | SectionRegion;

export type LongAnswerPlan =
  | { collapsible: false }
  | { collapsible: true; regions: AnswerRegion[] };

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

/**
 * Split only on the shallowest heading level that actually sections the
 * answer (at least two headings). A lone title does not swallow later
 * sibling sections. Deeper headings stay inside the parent section.
 */
function primaryLevel(hits: HeadingHit[]): number | null {
  if (hits.length === 0) return null;
  const counts = new Map<number, number>();
  for (const hit of hits) counts.set(hit.level, (counts.get(hit.level) ?? 0) + 1);
  const levels = [...counts.keys()].sort((a, b) => a - b);
  for (const level of levels) {
    if ((counts.get(level) ?? 0) >= 2) return level;
  }
  return null;
}

function groupParts(markdown: string): AnswerPart[] {
  const parts: AnswerPart[] = [];
  let prose: AssistantBlock[] = [];
  const flush = () => {
    if (prose.length === 0) return;
    parts.push({ kind: "prose", blocks: prose });
    prose = [];
  };
  for (const block of splitAssistantBlocks(markdown)) {
    if (block.type === "choices") {
      flush();
      parts.push({ kind: "choices", block });
      continue;
    }
    prose.push(block);
  }
  flush();
  return parts;
}

export function sectionToggleName(title: string, open: boolean): string {
  const plain = title.replace(/\uE000([^\uE001]*)\uE001/g, "$1").trim();
  return `${plain} ${open ? SECTION_CLOSE_LABEL : SECTION_OPEN_LABEL}`;
}

/** Marks buttons that open or close a long-answer section. Chat pauses auto-follow on these. */
export const ANSWER_DISCLOSURE_ATTR = "data-answer-disclosure";

/** A CommonMark thematic break (`---`, `***`, `___`, including spaces between markers). */
function isThematicBreak(line: string): boolean {
  return /^ {0,3}(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/.test(line);
}

/**
 * True when the lead-in has a sentence, list, code, or other body.
 * A title, blank lines, and rules are not a conclusion the reader can stop on.
 */
function introHasProse(introLines: string[]): boolean {
  for (const line of introLines) {
    if (line.trim() === "") continue;
    if (isThematicBreak(line)) continue;
    if (matchHeading(line)) continue;
    return true;
  }
  return false;
}

/**
 * Presentation plan for a finished assistant answer.
 * `length` is the unmarked answer length when `text` carries han marks.
 * Streaming answers are never collapsed.
 */
export function planLongAnswer(
  text: string,
  options?: { streaming?: boolean; length?: number },
): LongAnswerPlan {
  if (options?.streaming) return { collapsible: false };
  const length = options?.length ?? text.length;
  if (length < LONG_ANSWER_MIN_CHARS) return { collapsible: false };

  const lines = text.replace(/\r\n/g, "\n").split("\n");
  const hits = headingHits(lines);
  const level = primaryLevel(hits);
  if (level == null) return { collapsible: false };
  const splits = hits.filter((hit) => hit.level === level);
  if (splits.length < 2) return { collapsible: false };

  const regions: AnswerRegion[] = [];
  const introLines = lines.slice(0, splits[0]!.index);
  const intro = introLines.join("\n");
  const hasIntroProse = introHasProse(introLines);
  if (intro.trim()) regions.push({ kind: "intro", parts: groupParts(intro) });

  splits.forEach((hit, index) => {
    const end = splits[index + 1]?.index ?? lines.length;
    const body = lines.slice(hit.index + 1, end).join("\n");
    regions.push({
      kind: "section",
      title: hit.title,
      level: hit.level,
      defaultOpen: false,
      parts: groupParts(body),
    });
  });

  let seen = 0;
  for (const region of regions) {
    if (region.kind !== "section") continue;
    region.defaultOpen = !hasIntroProse && seen === 0;
    seen += 1;
  }
  return { collapsible: true, regions };
}
