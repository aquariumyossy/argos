/** A user prompt taller than this, in lines, collapses in the transcript. */
export const PROMPT_COLLAPSE_LINE_LIMIT = 6;

/**
 * A single line longer than this wraps past the collapsed height in the
 * user bubble (about 36 characters per line).
 */
export const PROMPT_COLLAPSE_CHAR_LIMIT = 220;

export const PROMPT_EXPAND_LABEL = "全部表示";
export const PROMPT_COLLAPSE_LABEL = "短く表示";

/** Display only. The stored text, including what is clipped, is still sent. */
export function promptIsLong(text: string): boolean {
  const normalized = text.replace(/\r\n/g, "\n");
  if (normalized.split("\n").length > PROMPT_COLLAPSE_LINE_LIMIT) return true;
  return normalized.trim().length > PROMPT_COLLAPSE_CHAR_LIMIT;
}
