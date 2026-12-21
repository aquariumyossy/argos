/** Title and body extracted from an imported Markdown / text file. */
export type ImportedNoteText = {
  title: string;
  memo: string;
};

function stripBom(text: string): string {
  return text.replace(/^\uFEFF/, "");
}

function filenameTitle(filename: string): string {
  const base = filename.replace(/^.*[\\/]/, "").replace(/\.[^.]+$/, "").trim();
  return base || "無題のノート";
}

/**
 * If the first non-empty line is a Markdown `# Heading`, use it as the title
 * and drop that single heading line (and one following blank line) so a round
 * trip with Argos's MD export does not duplicate `# Title`.
 */
export function extractImportedNote(filename: string, text: string): ImportedNoteText {
  const raw = stripBom(text);
  const lines = raw.split(/\r?\n/);
  let index = 0;
  while (index < lines.length && lines[index].trim() === "") index += 1;
  if (index < lines.length) {
    const heading = lines[index].match(/^#\s+(.+?)\s*$/);
    if (heading) {
      const title = heading[1].trim() || filenameTitle(filename);
      let rest = lines.slice(index + 1);
      if (rest[0] === "") rest = rest.slice(1);
      return { title, memo: rest.join("\n") };
    }
  }
  return { title: filenameTitle(filename), memo: raw };
}

export function titlesMatch(a: string, b: string): boolean {
  return a.trim() === b.trim();
}

export function existingTitleSet(titles: string[]): Set<string> {
  return new Set(titles.map((title) => title.trim()).filter(Boolean));
}

/** Next unused title: `題`, then `題（コピー）`, `題（コピー2）`, … */
export function uniqueCopyTitle(title: string, taken: Set<string>): string {
  const base = title.trim() || "無題のノート";
  if (!taken.has(base)) return base;
  const first = `${base}（コピー）`;
  if (!taken.has(first)) return first;
  let n = 2;
  while (taken.has(`${base}（コピー${n}）`)) n += 1;
  return `${base}（コピー${n}）`;
}

export type BundledAddPlan = {
  id: string;
  title: string;
  memo: string;
  skip: boolean;
  reason?: string;
};

export function planBundledAdds(
  selected: { id: string; title: string; memo: string }[],
  existingTitles: string[],
  copyIds: Set<string>,
): BundledAddPlan[] {
  const taken = existingTitleSet(existingTitles);
  return selected.map((item) => {
    if (taken.has(item.title.trim()) && !copyIds.has(item.id)) {
      return { ...item, skip: true, reason: "同名あり" };
    }
    const title = taken.has(item.title.trim())
      ? uniqueCopyTitle(item.title, taken)
      : item.title.trim();
    taken.add(title);
    return { id: item.id, title, memo: item.memo, skip: false };
  });
}

export type FileImportPlan = {
  filename: string;
  title: string;
  memo: string;
  skip: boolean;
  reason?: string;
};

export function planFileImports(
  files: { filename: string; text: string }[],
  existingTitles: string[],
): FileImportPlan[] {
  const taken = existingTitleSet(existingTitles);
  return files.map((file) => {
    if (!file.text.trim()) {
      return {
        filename: file.filename,
        title: "",
        memo: "",
        skip: true,
        reason: "空のファイル",
      };
    }
    const extracted = extractImportedNote(file.filename, file.text);
    if (taken.has(extracted.title.trim())) {
      return {
        filename: file.filename,
        title: extracted.title,
        memo: extracted.memo,
        skip: true,
        reason: "同名あり",
      };
    }
    taken.add(extracted.title.trim());
    return {
      filename: file.filename,
      title: extracted.title,
      memo: extracted.memo,
      skip: false,
    };
  });
}

export function formatBundledAddResult(added: number, skipped: number): string {
  if (added === 0 && skipped === 0) return "追加するひな形が選ばれていません";
  if (skipped === 0) return `${added}件のひな形を追加しました`;
  if (added === 0) return `${skipped}件は同名のため追加しませんでした`;
  return `${added}件のひな形を追加しました（${skipped}件は同名のため追加しませんでした）`;
}

export function formatFileImportResult(
  imported: number,
  skipped: number,
  empty: number,
): string {
  const parts = [`${imported}件のノートを取り込みました`];
  if (skipped > 0) parts.push(`${skipped}件は同名のため取り込みませんでした`);
  if (empty > 0) parts.push(`${empty}件は空のため取り込みませんでした`);
  return parts.join("。");
}
