import { describe, expect, it } from "vitest";
import { BUNDLED_NOTE_TEMPLATES } from "./catalog";

const PERSONAL_NAMES = [
  "山田",
  "佐藤",
  "鈴木",
  "高橋",
  "田中",
  "伊藤",
  "渡辺",
  "吉田",
  "秀平",
  "甲野",
  "乙野",
  "千代田",
  "太郎",
  "花子",
];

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
      for (const name of PERSONAL_NAMES) {
        expect(item.memo, item.id).not.toContain(name);
        expect(item.title, item.id).not.toContain(name);
      }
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
    }
    for (const item of BUNDLED_NOTE_TEMPLATES.filter((row) => row.kind === "procedure")) {
      expect(htmlFences(item.memo), item.id).toHaveLength(0);
    }
  });
});
