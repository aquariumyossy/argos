import { describe, expect, it } from "vitest";
import guide from "./guide.json";
import { renderUsageText, usageSections } from "./usageGuide";

describe("shared usage source", () => {
  it("builds the settings text and the LLM reference from the same sections", () => {
    expect(usageSections).toEqual(guide.sections);
    expect(usageSections.map((section) => section.title)).toEqual([
      "検索",
      "ポップアップ",
      "フォルダ",
      "メール",
      "予定表",
      "ノート",
      "チャット",
      "行動予定",
      "Word と Excel",
      "スキャン",
      "ウェブ検索",
      "インデックス共有",
      "チャットから変える設定",
      "チャットのツール",
    ]);
    expect(renderUsageText()).toBe(
      guide.sections.map((section) => `${section.title}\n${section.body}`).join("\n\n"),
    );
    for (const section of guide.sections) {
      expect(renderUsageText()).toContain(section.title);
      expect(renderUsageText()).toContain(section.body);
    }
  });
});
