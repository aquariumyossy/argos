/** Quiet copy shown while a delegated model is still working. */
export const SUBAGENT_WORKING_LABEL = "サブエージェントが作業中…";

/**
 * True only for child progress lines such as `サブエージェント（調査）…`.
 * The parent `delegate_subagent…` hint is sent after the children finish.
 */
export function isSubagentProgressText(text: string): boolean {
  return text.trim().includes("サブエージェント（");
}

export function isSubagentWorking(input: {
  toolHint?: string;
  status?: string;
}): boolean {
  return isSubagentProgressText(input.toolHint ?? "") || isSubagentProgressText(input.status ?? "");
}
