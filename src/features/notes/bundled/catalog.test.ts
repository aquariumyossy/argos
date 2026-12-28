import { describe, expect, it } from "vitest";
import { BUNDLED_NOTE_TEMPLATES } from "./catalog";

function htmlFences(memo: string): string[] {
  const fences: string[] = [];
  const lines = memo.split(/\n/);
  let i = 0;
  while (i < lines.length) {
    if (/^```html\s*$/i.test(lines[i].trim()) || /^```html\s*$/i.test(lines[i])) {
      const body: string[] = [];
      i += 1;
      let closed = false;
      while (i < lines.length) {
        if (/^```\s*$/.test(lines[i])) {
          closed = true;
          break;
        }
        body.push(lines[i]);
        i += 1;
      }
      if (closed) fences.push(body.join("\n"));
    }
    i += 1;
  }
  return fences;
}

describe("bundled note templates", () => {
  it("ships 11 unique Japanese legal-practice templates", () => {
    expect(BUNDLED_NOTE_TEMPLATES).toHaveLength(11);
    const ids = BUNDLED_NOTE_TEMPLATES.map((item) => item.id);
    const titles = BUNDLED_NOTE_TEMPLATES.map((item) => item.title);
    expect(new Set(ids).size).toBe(11);
    expect(new Set(titles).size).toBe(11);
    expect(BUNDLED_NOTE_TEMPLATES.filter((item) => item.kind === "html")).toHaveLength(6);
    expect(BUNDLED_NOTE_TEMPLATES.filter((item) => item.kind === "procedure")).toHaveLength(5);
    for (const item of BUNDLED_NOTE_TEMPLATES) {
      expect(item.title.startsWith("【手順】")).toBe(true);
      expect(item.memo).toContain("read_note");
      expect(item.memo).toContain("search_index");
      expect(item.memo).toContain("read_unit");
      expect(item.memo).toContain("look_image");
      expect(item.memo).toContain("要確認");
      expect(item.memo).toContain("利用者");
      expect(item.description.length).toBeGreaterThan(8);
    }
  });

  it("keeps one html fence and one ARGOS_DATA marker on HTML templates", () => {
    for (const item of BUNDLED_NOTE_TEMPLATES.filter((row) => row.kind === "html")) {
      const fences = htmlFences(item.memo);
      expect(fences, item.id).toHaveLength(1);
      const html = fences[0];
      expect(html.split("/*ARGOS_DATA*/").length - 1, item.id).toBe(1);
      expect(html, item.id).toMatch(/var D = \/\*ARGOS_DATA\*\//);
      expect(html, item.id).not.toMatch(/\/\*ARGOS_DATA\*\/\s*[{["'`0-9]/);
      expect(html, item.id).toContain("@page");
      expect(html, item.id).toContain("@media print");
      expect(item.memo, item.id).toContain("template_note_id");
      expect(item.memo, item.id).toContain("create_html");
      expect(item.memo, item.id).toContain("仕上げ確認");
      expect(item.memo, item.id).toContain("output_file");
      expect(item.memo, item.id).toContain("edit_html");
    }
    for (const item of BUNDLED_NOTE_TEMPLATES.filter((row) => row.kind === "procedure")) {
      expect(htmlFences(item.memo), item.id).toHaveLength(0);
    }
  });

  it("keeps the combined documentary and electronic evidence-statement format", () => {
    const item = BUNDLED_NOTE_TEMPLATES.find((row) => row.id === "shoko-setsumei");
    expect(item).toBeDefined();
    const memo = item?.memo ?? "";
    expect(memo).toContain("民訴規則137条");
    expect(memo).toContain("民訴規則149条の2");
    expect(memo).toContain("裁判所・事件番号");
    expect(memo).toContain("証拠説明書（１）");
    expect(memo).toContain("提出日");
    expect(memo).toContain("肩書・氏名等");
    expect(memo).toContain(
      "※「標目」欄に原本・写しの記載がないものは、民事訴訟法２３１条の２の電磁的記録として提出するものである。",
    );
    expect(memo).toContain("| 号証 | 標目 | 作成年月日 | 作成者 | 立証趣旨 | 備考 |");
    expect(memo).not.toContain("原本・写しの別");
    expect(memo).toContain("甲001");
    expect(memo).toContain("甲002-1");
    expect(memo).toContain("乙A001");
    expect(memo).toContain("R5.10.1");
    expect(memo).toContain("H30.12.1");
    expect(memo).toContain("R5.10.1頃作成");
    expect(memo).toContain("R5.10頃作成");
    expect(memo).toContain("紙を電子化");
    expect(memo).toContain("もともとの証拠の作成者と作成年月日");
  });
});
