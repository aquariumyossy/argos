import { describe, expect, it } from "vitest";
import { buildNoteExportMarkdown } from "./exportNoteText";
import {
  extractImportedNote,
  formatBundledAddResult,
  formatFileImportResult,
  planBundledAdds,
  planFileImports,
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
  });
});
