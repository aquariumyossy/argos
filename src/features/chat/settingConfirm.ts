/** Kept in step with `SETTING_MARKER` in `src-tauri/src/llm/chat_settings.rs`. */
export const SETTING_MARKER = "[[argos-setting]]";

export type SettingConfirm = {
  id: string;
  line: string;
};

/** A notice Argos saved for a setting that waits on 変更する. */
export function parseSettingConfirm(content: string): SettingConfirm | null {
  const lines = content.split(/\r?\n/);
  let id: string | null = null;
  const label: string[] = [];
  for (const line of lines) {
    if (!line.startsWith(`${SETTING_MARKER}\t`)) {
      if (line.trim()) label.push(line.trim());
      continue;
    }
    if (id) return null;
    const rest = line.slice(SETTING_MARKER.length + 1).trim();
    if (!rest || /\s/.test(rest)) return null;
    id = rest;
  }
  if (!id) return null;
  return { id, line: label.join("\n") || "設定を変更します。" };
}
