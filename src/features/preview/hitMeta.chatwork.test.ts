import { describe, expect, it } from "vitest";
import { isChatworkHit, isOutlookHit, outlookOpenPath } from "./hitMeta";
import type { SearchHit } from "./types";

function hit(path: string): SearchHit {
  return {
    id: "1",
    title: "t",
    snippet: "",
    path,
    score: 1,
    source: "local",
    previewText: "",
    highlightTerms: [],
    matchCount: 1,
    paragraphs: [],
    unitLabel: "",
    mailFrom: "",
    mailDate: "",
    mailConversationId: "",
    mailFolder: "Room",
    docKind: "email",
  };
}

describe("hitMeta chatwork", () => {
  it("detects chatwork paths", () => {
    expect(isChatworkHit(hit("chatwork:10/20"))).toBe(true);
    expect(isOutlookHit(hit("chatwork:10/20"))).toBe(false);
  });

  it("keeps outlook separate", () => {
    expect(isOutlookHit(hit("outlook:store/entry"))).toBe(true);
  });

  it("outlookOpenPath includes chatwork virtual paths", () => {
    expect(outlookOpenPath("chatwork:10/20")).toBe("chatwork:10/20");
    expect(outlookOpenPath(undefined, "chatwork:10/20")).toBe("chatwork:10/20");
    expect(outlookOpenPath("C:\\file.txt")).toBeNull();
  });
});