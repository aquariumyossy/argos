import { describe, expect, it } from "vitest";
import { buildNoteExportMarkdown } from "./exportNoteText";
import {
  decodeImportBytes,
  extractImportedNote,
  formatBundledAddResult,
  formatFileImportResult,
  MAX_IMPORT_FILE_BYTES,
  planBundledAdds,
  planFileImports,
  readImportFile,
  uniqueCopyTitle,
} from "./importNotes";

describe("extractImportedNote", () => {
  it("round-trips Argos MD export headings", () => {
    const markdown = buildNoteExportMarkdown(
      { title: "事件メモ", memo: "本文です。\n続き" },
      [],
    );
    const extracted = extractImportedNote("事件メモ.md", markdown);
    expect(extracted.title).toBe("事件メモ");
    expect(extracted.memo.trim()).toBe("本文です。\n続き");
    expect(extracted.memo.startsWith("# ")).toBe(false);
  });

  it("uses the filename when there is no leading heading", () => {
    const extracted = extractImportedNote("準備書面.txt", "見出しではない本文");
    expect(extracted.title).toBe("準備書面");
    expect(extracted.memo).toBe("見出しではない本文");
  });
});

describe("planBundledAdds", () => {
  it("skips duplicate titles unless copy is requested", () => {
    const selected = [
      { id: "a", title: "【手順】時系列表の作り方", memo: "A" },
      { id: "b", title: "【手順】契約書レビュー整理ノート", memo: "B" },
    ];
    const skipped = planBundledAdds(selected, ["【手順】時系列表の作り方"], new Set());
    expect(skipped[0].skip).toBe(true);
    expect(skipped[1].skip).toBe(false);
    const copied = planBundledAdds(
      selected,
      ["【手順】時系列表の作り方"],
      new Set(["a"]),
    );
    expect(copied[0].skip).toBe(false);
    expect(copied[0].title).toBe("【手順】時系列表の作り方（コピー）");
    expect(uniqueCopyTitle("題", new Set(["題", "題（コピー）"]))).toBe("題（コピー2）");
  });
});

describe("planFileImports", () => {
  it("never overwrites and reports empty files", () => {
    const plans = planFileImports(
      [
        { filename: "a.md", text: "# 既存\n\n新しい本文" },
        { filename: "b.md", text: "   " },
        { filename: "c.txt", text: "別ノート" },
      ],
      ["既存"],
    );
    expect(plans[0].skip).toBe(true);
    expect(plans[1].reason).toBe("空のファイル");
    expect(plans[2].skip).toBe(false);
    expect(plans[2].title).toBe("c");
  });
});

describe("import result text", () => {
  it("reports counts in Japanese", () => {
    expect(formatBundledAddResult(3, 0)).toBe("3件のひな形を追加しました");
    expect(formatFileImportResult(2, 1, 1)).toContain("2件のノートを取り込みました");
    expect(
      formatFileImportResult(0, 0, 0, [
        { filename: "bad.exe", reason: "取り込めるのは .md と .txt だけです" },
      ]),
    ).toContain("bad.exe");
  });
});

function bytesFile(name: string, bytes: Uint8Array, size = bytes.byteLength) {
  return {
    name,
    size,
    arrayBuffer: async () =>
      bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
  };
}

describe("readImportFile", () => {
  it("reads UTF-8 markdown and text", async () => {
    const md = await readImportFile(
      bytesFile("memo.md", new TextEncoder().encode("# 見出し\n\n本文")),
    );
    expect(md.ok).toBe(true);
    if (md.ok) expect(md.text).toContain("本文");
    const txt = await readImportFile(
      bytesFile("memo.TXT", new TextEncoder().encode("テキスト本文")),
    );
    expect(txt.ok).toBe(true);
    if (txt.ok) expect(txt.text).toBe("テキスト本文");
  });

  it("decodes Shift_JIS text without replacement characters", async () => {
    const sjis = Uint8Array.from([
      0x93, 0xfa, 0x96, 0x7b, 0x8c, 0xea, 0x82, 0xcc, 0x96, 0x7b, 0x95, 0xb6,
    ]);
    const decoded = decodeImportBytes(sjis);
    expect(decoded.ok).toBe(true);
    if (decoded.ok) {
      expect(decoded.text).toBe("日本語の本文");
      expect(decoded.text.includes("\uFFFD")).toBe(false);
    }
    const file = await readImportFile(bytesFile("sjis.txt", sjis));
    expect(file.ok).toBe(true);
    if (file.ok) expect(file.text).toBe("日本語の本文");
  });

  it("rejects oversized files, bad extensions, and binary bytes", async () => {
    const big = await readImportFile(
      bytesFile("big.md", new TextEncoder().encode("x"), MAX_IMPORT_FILE_BYTES + 1),
    );
    expect(big.ok).toBe(false);
    if (!big.ok) expect(big.reason).toContain("大きすぎ");
    const exe = await readImportFile(
      bytesFile("note.exe", new TextEncoder().encode("本文")),
    );
    expect(exe.ok).toBe(false);
    if (!exe.ok) expect(exe.reason).toContain(".md");
    const binary = await readImportFile(
      bytesFile("bin.txt", Uint8Array.from([0x61, 0x00, 0x62])),
    );
    expect(binary.ok).toBe(false);
    if (!binary.ok) expect(binary.reason).toContain("バイナリ");
    const invalid = decodeImportBytes(Uint8Array.from([0xff, 0xff, 0xff]));
    expect(invalid.ok).toBe(false);
    if (!invalid.ok) expect(invalid.reason).toContain("文字コード");
  });
});
