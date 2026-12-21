/** Title and body extracted from an imported Markdown / text file. */
export type ImportedNoteText = {
  title: string;
  memo: string;
};

export const MAX_IMPORT_FILE_BYTES = 1024 * 1024;

export type ImportFileRead =
  | { ok: true; filename: string; text: string }
  | { ok: false; filename: string; reason: string };

export function importExtensionAllowed(filename: string): boolean {
  const lower = filename.toLowerCase();
  return lower.endsWith(".md") || lower.endsWith(".txt");
}

export function decodeImportBytes(bytes: Uint8Array): { ok: true; text: string } | { ok: false; reason: string } {
  if (bytes.includes(0)) {
    return { ok: false, reason: "バイナリファイルは取り込めません" };
  }
  try {
    return { ok: true, text: new TextDecoder("utf-8", { fatal: true }).decode(bytes) };
  } catch {
    try {
      return { ok: true, text: new TextDecoder("shift_jis", { fatal: true }).decode(bytes) };
    } catch {
      return { ok: false, reason: "文字コードを判定できませんでした" };
    }
  }
}

export async function readImportFile(file: {
  name: string;
  size: number;
  arrayBuffer: () => Promise<ArrayBuffer>;
}): Promise<ImportFileRead> {
  const filename = file.name;
  if (!importExtensionAllowed(filename)) {
    return { ok: false, filename, reason: "取り込めるのは .md と .txt だけです" };
  }
  if (file.size > MAX_IMPORT_FILE_BYTES) {
    return { ok: false, filename, reason: "ファイルが大きすぎます（上限 1 MiB）" };
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  const decoded = decodeImportBytes(bytes);
  if (!decoded.ok) {
    return { ok: false, filename, reason: decoded.reason };
  }
  return { ok: true, filename, text: decoded.text };
}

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
  rejected: { filename: string; reason: string }[] = [],
): string {
  const parts = [`${imported}件のノートを取り込みました`];
  if (skipped > 0) parts.push(`${skipped}件は同名のため取り込みませんでした`);
  if (empty > 0) parts.push(`${empty}件は空のため取り込みませんでした`);
  if (rejected.length > 0) {
    const detail = rejected
      .map((item) => `${item.filename}（${item.reason}）`)
      .join("、");
    parts.push(`${rejected.length}件は取り込めませんでした: ${detail}`);
  }
  return parts.join("。");
}
