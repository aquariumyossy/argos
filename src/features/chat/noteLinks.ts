import { noteIdFromArgosHref } from "./assistantMd";

/** Kept in step with `NOTE_LINK_MARKER` in the note tools. */
export const NOTE_LINK_MARKER = "[[argos-note]]";

export type NoteLink = {
  id: string;
  title: string;
};

export type NoteLinkMessage = {
  id: string;
  role: string;
  content: string;
  kind?: string;
  toolName?: string;
};

/**
 * One button per note written in the turn, on the assistant reply that follows.
 * The same note keeps the last title. If the reply was never stored, the button
 * stays on the tool row so a cancelled turn can still be opened.
 */
export function noteLinksByMessage(
  messages: readonly NoteLinkMessage[],
): Map<string, NoteLink[]> {
  const assigned = new Map<string, NoteLink[]>();
  let turn: NoteLinkMessage[] = [];
  const flush = () => {
    if (turn.length > 0) assignTurn(turn, assigned);
    turn = [];
  };
  for (const message of messages) {
    if (message.role === "user") {
      flush();
      continue;
    }
    turn.push(message);
  }
  flush();
  return assigned;
}

function assignTurn(
  turn: readonly NoteLinkMessage[],
  assigned: Map<string, NoteLink[]>,
) {
  const found: { index: number; id: string; note: NoteLink }[] = [];
  turn.forEach((message, index) => {
    const note = noteLinkFromMessage(message);
    if (note) found.push({ index, id: message.id, note });
  });
  const unique = keepLastNote(found);
  if (unique.length === 0) return;
  const lastNote = unique[unique.length - 1].index;
  let replyId = "";
  for (let index = turn.length - 1; index > lastNote; index -= 1) {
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
      unique.map((item) => item.note),
    );
    return;
  }
  for (const item of unique) {
    const list = assigned.get(item.id) ?? [];
    list.push(item.note);
    assigned.set(item.id, list);
  }
}

function keepLastNote(
  found: readonly { index: number; id: string; note: NoteLink }[],
): { index: number; id: string; note: NoteLink }[] {
  const lastAt = new Map<string, number>();
  found.forEach((item, index) => {
    lastAt.set(item.note.id, index);
  });
  return found.filter((item, index) => lastAt.get(item.note.id) === index);
}

function noteLinkFromMessage(message: NoteLinkMessage): NoteLink | null {
  const tool = (message.toolName ?? "").trim();
  if (message.role !== "tool") return null;
  if (tool !== "create_note" && tool !== "write_note") return null;
  let found: NoteLink | null = null;
  for (const raw of message.content.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line.startsWith(`${NOTE_LINK_MARKER}\t`)) continue;
    const parts = line.split("\t");
    const id = noteIdFromArgosHref(`argos://note/${parts[1]?.trim() ?? ""}`);
    if (!id) continue;
    const title = parts.slice(2).join("\t").replace(/[\r\n]/g, "").trim() || "無題";
    found = { id, title };
  }
  return found;
}

/** Drop the internal marker from tool text shown in the process details. */
export function hideNoteLinkMarker(content: string): string {
  return content
    .split(/\r?\n/)
    .filter((line) => !line.trim().startsWith(`${NOTE_LINK_MARKER}\t`))
    .join("\n")
    .replace(/\n{3,}/g, "\n\n");
}
