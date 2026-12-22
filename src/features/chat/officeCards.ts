import { bareOfficeKind, parseOfficeFileNotice, type OfficeKind } from "./officeFile";
import { editOfficeFileLink } from "./officeOutput";

/** Kept in step with `CARDS_MARKER` / `DELETED_MARKER` in `created_files.rs`. */
export const CARDS_MARKER = "[[argos-cards]]";
export const DELETED_MARKER = "[[argos-deleted]]";
export const SHOW_OUTPUT_TOOL = "show_output_files";
export const DELETE_OUTPUT_TOOL = "delete_output_file";

/** Drop internal card and delete markers from text shown in 処理の過程. */
export function hideFileMarkers(content: string): string {
  return content
    .split(/\r?\n/)
    .filter((line) => {
      const trimmed = line.trim();
      return !trimmed.startsWith(`${CARDS_MARKER}\t`) && !trimmed.startsWith(`${DELETED_MARKER}\t`);
    })
    .join("\n")
    .replace(/\n{3,}/g, "\n\n");
}

export type OfficeCardFile = {
  kind: OfficeKind;
  name: string;
  /** Bare name of the attachment an edit started from. */
  sourceName?: string;
};

export type OfficeCardMessage = {
  id: string;
  role: string;
  content: string;
  kind?: string;
  toolName?: string;
};

/**
 * One card per output file the model chose to show, on the assistant reply
 * that follows those files. No choice falls back to every file from the turn.
 * The same output file (its bare name; the card has no path) keeps only the
 * last card in that turn. A file deleted later in the chat does not keep a
 * card. If the reply was never stored, that last card stays on the notice or
 * tool row that announced it, so a cancelled turn can still be opened.
 */
export function officeCardsByMessage(
  messages: readonly OfficeCardMessage[],
): Map<string, OfficeCardFile[]> {
  const assigned = new Map<string, OfficeCardFile[]>();
  let turn: OfficeCardMessage[] = [];
  let turnStart = 0;
  const flush = () => {
    if (turn.length > 0) assignTurn(messages, turnStart, turn, assigned);
    turn = [];
  };
  messages.forEach((message, index) => {
    if (message.role === "user") {
      flush();
      turnStart = index + 1;
      return;
    }
    turn.push(message);
  });
  flush();
  return assigned;
}

function assignTurn(
  messages: readonly OfficeCardMessage[],
  turnStart: number,
  turn: readonly OfficeCardMessage[],
  assigned: Map<string, OfficeCardFile[]>,
) {
  const found: { index: number; id: string; file: OfficeCardFile }[] = [];
  turn.forEach((message, index) => {
    const file = officeCardFromMessage(message);
    if (file) found.push({ index, id: message.id, file });
  });
  let unique = keepLastOutputFile(found);
  const selection = cardSelection(turn);
  if (selection) {
    const matched = unique.filter((item) =>
      selection.some((name) => sameFile(name, item.file.name)),
    );
    if (matched.length > 0) unique = matched;
  }
  unique = unique.filter(
    (item) => !deletedAfter(messages, item.file.name, turnStart + item.index),
  );
  if (unique.length === 0) return;
  const lastFile = unique[unique.length - 1].index;
  let replyId = "";
  for (let index = turn.length - 1; index > lastFile; index -= 1) {
    const message = turn[index];
    if (
      message.role === "assistant" &&
      message.kind !== "notice" &&
      message.kind !== "routine"
    ) {
      replyId = message.id;
      break;
    }
  }
  if (replyId) {
    assigned.set(
      replyId,
      unique.map((item) => item.file),
    );
    return;
  }
  for (const item of unique) {
    const list = assigned.get(item.id) ?? [];
    list.push(item.file);
    assigned.set(item.id, list);
  }
}

/** Later result for the same output name wins. Its place in the turn is kept. */
function keepLastOutputFile(
  found: readonly { index: number; id: string; file: OfficeCardFile }[],
): { index: number; id: string; file: OfficeCardFile }[] {
  const lastAt = new Map<string, number>();
  found.forEach((item, index) => {
    lastAt.set(item.file.name, index);
  });
  return found.filter((item, index) => lastAt.get(item.file.name) === index);
}

/** Names from the last show_output_files call. Null means show every file. */
function cardSelection(turn: readonly OfficeCardMessage[]): string[] | null {
  let selected: string[] | null = null;
  let saw = false;
  for (const message of turn) {
    if (message.role !== "tool" || message.toolName !== SHOW_OUTPUT_TOOL) continue;
    saw = true;
    selected = markerNames(message.content, CARDS_MARKER);
  }
  if (!saw || !selected || selected.length === 0) return null;
  return selected;
}

function deletedAfter(
  messages: readonly OfficeCardMessage[],
  name: string,
  createIndex: number,
): boolean {
  for (let index = createIndex + 1; index < messages.length; index += 1) {
    const message = messages[index];
    if (message.role !== "tool" || message.toolName !== DELETE_OUTPUT_TOOL) continue;
    if (markerNames(message.content, DELETED_MARKER).some((item) => sameFile(item, name))) {
      return true;
    }
  }
  return false;
}

function markerNames(content: string, marker: string): string[] {
  for (const line of content.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed.startsWith(marker)) continue;
    const rest = trimmed.slice(marker.length).replace(/^[\t ]+/, "");
    if (!rest) return [];
    return rest
      .split("\t")
      .map((name) => name.trim())
      .filter((name) => bareOfficeKind(name));
  }
  return [];
}

function sameFile(left: string, right: string): boolean {
  return left.toLowerCase() === right.toLowerCase();
}

function officeCardFromMessage(message: OfficeCardMessage): OfficeCardFile | null {
  if (message.kind === "notice") {
    const parsed = parseOfficeFileNotice(message.content);
    if (!parsed) return null;
    return { kind: parsed.kind, name: parsed.name };
  }
  if (message.role !== "tool") return null;
  const parsed = editOfficeFileLink(message.toolName, message.content);
  if (!parsed) return null;
  return parsed.sourceName
    ? { kind: parsed.kind, name: parsed.name, sourceName: parsed.sourceName }
    : { kind: parsed.kind, name: parsed.name };
}
