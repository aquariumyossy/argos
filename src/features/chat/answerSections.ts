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

function matchHeading(line: string): { level: number; title: string } | null {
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
  const intro = lines.slice(0, splits[0]!.index).join("\n");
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

  const hasIntro = regions.some((region) => region.kind === "intro");
  let seen = 0;
  for (const region of regions) {
    if (region.kind !== "section") continue;
    region.defaultOpen = !hasIntro && seen === 0;
    seen += 1;
  }
  return { collapsible: true, regions };
}
