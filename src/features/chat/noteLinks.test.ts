import { describe, expect, it } from "vitest";
import { noteLinksByMessage, type NoteLinkMessage } from "./noteLinks";

const id = "01234567-89ab-4def-8123-456789abcdef";

function written(title: string, noteId = id): string {
  return [
    `ノート『${title}』のメモ全体を置き換えました。id=${noteId}。反映済みです。`,
    `[[argos-note]]\t${noteId}\t${title}`,
    `argos://note/${noteId}`,
  ].join("\n");
}

function msg(
  id: string,
  role: string,
  content: string,
  extra: Partial<NoteLinkMessage> = {},
): NoteLinkMessage {
  return { id, role, content, ...extra };
}

describe("noteLinksByMessage", () => {
  it("puts the open button on the assistant reply after a successful write", () => {
    const links = noteLinksByMessage([
      msg("u", "user", "書いて"),
      msg("call", "assistant", "", { toolName: "" }),
      msg("tool", "tool", written("事件メモ"), { toolName: "write_note" }),
      msg("reply", "assistant", "書きました。"),
    ]);
    expect(links.get("reply")).toEqual([{ id, title: "事件メモ" }]);
    expect(links.has("tool")).toBe(false);
  });

  it("keeps the latest title when the same note is written twice", () => {
    const links = noteLinksByMessage([
      msg("u", "user", "書いて"),
      msg("t1", "tool", written("古い題"), { toolName: "create_note" }),
      msg("t2", "tool", written("新しい題"), { toolName: "write_note" }),
      msg("reply", "assistant", "更新しました。"),
    ]);
    expect(links.get("reply")).toEqual([{ id, title: "新しい題" }]);
  });

  it("stays on the tool row when the reply was not stored", () => {
    const links = noteLinksByMessage([
      msg("u", "user", "書いて"),
      msg("tool", "tool", written("事件メモ"), { toolName: "write_note" }),
    ]);
    expect(links.get("tool")).toEqual([{ id, title: "事件メモ" }]);
  });

  it("ignores reads and unsafe ids", () => {
    const links = noteLinksByMessage([
      msg("u", "user", "読んで"),
      msg("read", "tool", `note_id:${id}\nargos://note/${id}`, { toolName: "read_note" }),
      msg("bad", "tool", "[[argos-note]]\t../secret\t事件メモ", { toolName: "write_note" }),
      msg("reply", "assistant", "読みました。"),
    ]);
    expect(links.size).toBe(0);
  });
});
