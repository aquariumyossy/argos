export const CHAT_EDITABLE_FIELDS = [
  "officeRevisionAuthor",
  "officeSelfCheck",
  "llmAutoSwitch",
  "llmEndpoints",
  "llmSubagentEndpoint",
  "llmSubagentModel",
  "searxngUrl",
  "mailEnabled",
  "calendarEnabled",
  "ocrEngine",
] as const;

export type ChatEditableField = (typeof CHAT_EDITABLE_FIELDS)[number];

type ChatEditableValues = {
  officeRevisionAuthor: string;
  officeSelfCheck: boolean;
  llmAutoSwitch: boolean;
  llmEndpoints: unknown[];
  llmSubagentEndpoint: number;
  llmSubagentModel: string;
  searxngUrl: string;
  mailEnabled: boolean;
  calendarEnabled: boolean;
  ocrEngine: string;
};

/** Keep fields the user is editing. Refresh the rest from the server. */
export function mergeUntouchedChatFields<T extends ChatEditableValues>(
  current: T,
  fresh: T,
  dirty: ReadonlySet<ChatEditableField>,
): T {
  const next = { ...current };
  if (!dirty.has("officeRevisionAuthor")) {
    next.officeRevisionAuthor = fresh.officeRevisionAuthor;
  }
  if (!dirty.has("officeSelfCheck")) next.officeSelfCheck = fresh.officeSelfCheck;
  if (!dirty.has("llmAutoSwitch")) next.llmAutoSwitch = fresh.llmAutoSwitch;
  if (!dirty.has("llmEndpoints")) next.llmEndpoints = fresh.llmEndpoints;
  if (
    !dirty.has("llmEndpoints") &&
    !dirty.has("llmSubagentEndpoint") &&
    !dirty.has("llmSubagentModel")
  ) {
    next.llmSubagentEndpoint = fresh.llmSubagentEndpoint;
    next.llmSubagentModel = fresh.llmSubagentModel;
  }
  if (!dirty.has("searxngUrl")) next.searxngUrl = fresh.searxngUrl;
  if (!dirty.has("mailEnabled")) next.mailEnabled = fresh.mailEnabled;
  if (!dirty.has("calendarEnabled")) next.calendarEnabled = fresh.calendarEnabled;
  if (!dirty.has("ocrEngine")) next.ocrEngine = fresh.ocrEngine;
  return next;
}
