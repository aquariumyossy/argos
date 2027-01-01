export type SettingsTabId =
  | "howto"
  | "folders"
  | "mail"
  | "chatwork"
  | "calendar"
  | "words"
  | "options"
  | "llm"
  | "remote"
  | "credits";

export type SettingsTab = { id: SettingsTabId; label: string };

export type SettingsTabGroup = {
  id: string;
  label: string;
  tabs: SettingsTab[];
};

/** Sidebar groups. Tab ids stay the same so deep links keep working. */
export const SETTINGS_TAB_GROUPS: SettingsTabGroup[] = [
  {
    id: "basic",
    label: "基本",
    tabs: [
      { id: "howto", label: "操作方法" },
      { id: "folders", label: "フォルダ設定" },
      { id: "llm", label: "ローカルLLM" },
      { id: "options", label: "各種設定" },
    ],
  },
  {
    id: "share",
    label: "連携・共有",
    tabs: [
      { id: "mail", label: "メール設定" },
      { id: "chatwork", label: "Chatwork" },
      { id: "calendar", label: "予定表" },
      { id: "remote", label: "インデックス共有" },
    ],
  },
  {
    id: "manage",
    label: "管理",
    tabs: [
      { id: "words", label: "辞書登録" },
      { id: "credits", label: "クレジット" },
    ],
  },
];

export const SETTINGS_TABS: SettingsTab[] = SETTINGS_TAB_GROUPS.flatMap((group) => group.tabs);

export const SETTINGS_SAVE_TABS: ReadonlySet<SettingsTabId> = new Set([
  "mail",
  "chatwork",
  "calendar",
  "options",
  "llm",
  "remote",
]);
