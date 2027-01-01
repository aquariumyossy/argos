import { describe, expect, it } from "vitest";
import { settingsFormDirty } from "./settingsDirty";

const saved = {
  shortcut: "Ctrl+Alt+A",
  mailLastSyncAt: "1",
  ocrEngine: "windows",
  maxResults: 10,
};

describe("settingsFormDirty", () => {
  it("ignores sync timestamps and OCR status", () => {
    expect(
      settingsFormDirty(
        { ...saved, mailLastSyncAt: "2", ocrEngine: "ppocr-small" },
        saved,
        {},
        "",
      ),
    ).toBe(false);
  });

  it("detects unsaved form edits, number drafts, and a token draft", () => {
    expect(settingsFormDirty({ ...saved, shortcut: "Ctrl+Alt+B" }, saved, {}, "")).toBe(true);
    expect(settingsFormDirty(saved, saved, { maxResults: "12" }, "")).toBe(true);
    expect(settingsFormDirty(saved, saved, {}, "token")).toBe(true);
  });
});
