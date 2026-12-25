import { describe, expect, it } from "vitest";
import { mergeUntouchedChatFields, type ChatEditableField } from "./chatFields";

describe("mergeUntouchedChatFields", () => {
  it("refreshes fields the user has not edited", () => {
    const current = {
      officeRevisionAuthor: "古い名前",
      officeSelfCheck: true,
      llmAutoSwitch: false,
      llmEndpoints: ["saved"],
      searxngUrl: "",
      mailEnabled: false,
      calendarEnabled: false,
      ocrEngine: "windows",
    };
    const fresh = {
      officeRevisionAuthor: "利用者",
      officeSelfCheck: false,
      llmAutoSwitch: true,
      llmEndpoints: ["picked in chat"],
      searxngUrl: "http://127.0.0.1:8080",
      mailEnabled: true,
      calendarEnabled: true,
      ocrEngine: "ppocr-small",
    };
    const dirty = new Set<ChatEditableField>(["officeRevisionAuthor"]);
    expect(mergeUntouchedChatFields(current, fresh, dirty)).toEqual({
      officeRevisionAuthor: "古い名前",
      officeSelfCheck: false,
      llmAutoSwitch: true,
      llmEndpoints: ["picked in chat"],
      searxngUrl: "http://127.0.0.1:8080",
      mailEnabled: true,
      calendarEnabled: true,
      ocrEngine: "ppocr-small",
    });
  });

  it("keeps mail, calendar, and OCR fields the user is editing", () => {
    const current = {
      officeRevisionAuthor: "",
      officeSelfCheck: true,
      llmAutoSwitch: false,
      llmEndpoints: ["saved"],
      searxngUrl: "",
      mailEnabled: false,
      calendarEnabled: false,
      ocrEngine: "windows",
    };
    const fresh = {
      ...current,
      mailEnabled: true,
      calendarEnabled: true,
      ocrEngine: "ppocr-small",
    };
    const dirty = new Set<ChatEditableField>(["mailEnabled", "ocrEngine"]);
    expect(mergeUntouchedChatFields(current, fresh, dirty)).toEqual({
      ...current,
      calendarEnabled: true,
    });
  });

  it("keeps endpoint rows the user is editing", () => {
    const current = {
      officeRevisionAuthor: "",
      officeSelfCheck: true,
      llmAutoSwitch: false,
      llmEndpoints: ["typing"],
      searxngUrl: "",
      mailEnabled: false,
      calendarEnabled: false,
      ocrEngine: "windows",
    };
    const fresh = { ...current, llmEndpoints: ["picked in chat"] };
    const dirty = new Set<ChatEditableField>(["llmEndpoints"]);
    expect(mergeUntouchedChatFields(current, fresh, dirty).llmEndpoints).toEqual(["typing"]);
    expect(mergeUntouchedChatFields(current, fresh, new Set()).llmEndpoints).toEqual([
      "picked in chat",
    ]);
  });
});
