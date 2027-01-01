import { isImeKey } from "./features/chat/imeEnter";

export type AppKeyEvent = {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  isComposing?: boolean;
  keyCode?: number;
  nativeEvent?: { isComposing?: boolean };
};

export type AppKeyAction = "new-note" | "focus-search" | "save" | "rename";

function letter(event: AppKeyEvent): string {
  return event.key.length === 1 ? event.key.toLowerCase() : event.key;
}

/**
 * Window keys added for notes, search, save, and rename.
 * Ctrl+Alt combinations stay with the existing global shortcuts.
 * IME composition is ignored so conversion keys are not stolen.
 */
export function decideAppKey(event: AppKeyEvent): AppKeyAction | null {
  if (isImeKey(event)) return null;
  if (event.altKey) return null;
  if (event.key === "F2" && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
    return "rename";
  }
  const mod = event.ctrlKey || event.metaKey;
  if (!mod || event.shiftKey) return null;
  const key = letter(event);
  if (key === "n") return "new-note";
  if (key === "f") return "focus-search";
  if (key === "s") return "save";
  return null;
}

export function modalBlocksAppKeys(): boolean {
  return Boolean(
    document.querySelector('[aria-modal="true"], [role="dialog"], [role="alertdialog"]'),
  );
}
