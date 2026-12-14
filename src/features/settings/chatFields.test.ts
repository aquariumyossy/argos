import { describe, expect, it } from "vitest";
import { mergeUntouchedChatFields, type ChatEditableField } from "./chatFields";

describe("mergeUntouchedChatFields", () => {
  it("refreshes fields the user has not edited", () => {
    const current = {
      officeRevisionAuthor: "古い名前",
      officeSelfCheck: true,
      llmAutoSwitch: false,
      searxngUrl: "",
    };
    const fresh = {
      officeRevisionAuthor: "利用者",
      officeSelfCheck: false,
      llmAutoSwitch: true,
      searxngUrl: "http://127.0.0.1:8080",
    };
    const dirty = new Set<ChatEditableField>(["officeRevisionAuthor"]);
    expect(mergeUntouchedChatFields(current, fresh, dirty)).toEqual({
      officeRevisionAuthor: "古い名前",
      officeSelfCheck: false,
      llmAutoSwitch: true,
      searxngUrl: "http://127.0.0.1:8080",
    });
  });
});
