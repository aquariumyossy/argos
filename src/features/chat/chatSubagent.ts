/** Quiet copy shown while a delegated model is still working. */
export const SUBAGENT_WORKING_LABEL = "サブエージェントが作業中…";

/**
 * True when the live tool or status text is a parent delegate or a child progress line.
 * Existing events use `delegate_subagent…` and `サブエージェント（…）`.
 */
export function isSubagentProgressText(text: string): boolean {
  const value = text.trim();
  if (!value) return false;
  if (value.includes("サブエージェント")) return true;
  return /^delegate_subagent\b/i.test(value);
}

export function isSubagentWorking(input: {
  toolHint?: string;
  status?: string;
}): boolean {
  return isSubagentProgressText(input.toolHint ?? "") || isSubagentProgressText(input.status ?? "");
}
