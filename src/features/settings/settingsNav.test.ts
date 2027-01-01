import { describe, expect, it } from "vitest";
import { SETTINGS_TAB_GROUPS, SETTINGS_TABS } from "./settingsNav";

describe("settings tab groups", () => {
  it("keeps the 10 tabs under three always-visible headings", () => {
    expect(SETTINGS_TAB_GROUPS.map((group) => group.label)).toEqual([
      "基本",
      "連携・共有",
      "管理",
    ]);
    expect(SETTINGS_TAB_GROUPS[0].tabs.map((tab) => tab.label)).toEqual([
      "操作方法",
      "フォルダ設定",
      "ローカルLLM",
      "各種設定",
    ]);
    expect(SETTINGS_TAB_GROUPS[1].tabs.map((tab) => tab.label)).toEqual([
      "メール設定",
      "Chatwork",
      "予定表",
      "インデックス共有",
    ]);
    expect(SETTINGS_TAB_GROUPS[2].tabs.map((tab) => tab.label)).toEqual([
      "辞書登録",
      "クレジット",
    ]);
    expect(SETTINGS_TABS.map((tab) => tab.id)).toEqual([
      "howto",
      "folders",
      "llm",
      "options",
      "mail",
      "chatwork",
      "calendar",
      "remote",
      "words",
      "credits",
    ]);
  });
});
