import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

/** Tell Rust which chat thread (if any) is shown in an engaged chat window. */
export async function reportChatViewport(threadId: string | null): Promise<void> {
  const win = getCurrentWindow();
  let engaged = false;
  try {
    const focused =
      typeof win.isFocused === "function" ? await win.isFocused() : false;
    const visible =
      typeof win.isVisible === "function" ? await win.isVisible() : true;
    engaged = focused && visible;
  } catch {
    engaged = false;
  }
  try {
    await invoke("chat_report_viewport", {
      focused: engaged,
      threadId: threadId?.trim() ? threadId : null,
    });
  } catch {
    /* ignore when Rust is unavailable (unit tests) */
  }
}

export async function clearChatUnreadThread(threadId: string): Promise<void> {
  const id = threadId.trim();
  if (!id) return;
  try {
    await invoke("chat_clear_unread_thread", { threadId: id });
  } catch {
    /* ignore when Rust is unavailable (unit tests) */
  }
}