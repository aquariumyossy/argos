import { describe, expect, it } from "vitest";
import { decideAppKey, isEditableTarget, type AppKeyEvent } from "./appKeys";

function key(partial: Partial<AppKeyEvent> & { key: string }): AppKeyEvent {
  return {
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    isComposing: false,
    keyCode: 0,
    ...partial,
  };
}

describe("decideAppKey", () => {
  it("maps the new window keys", () => {
    expect(decideAppKey(key({ key: "n", ctrlKey: true }))).toBe("new-note");
    expect(decideAppKey(key({ key: "f", ctrlKey: true }))).toBe("focus-search");
    expect(decideAppKey(key({ key: "s", ctrlKey: true }))).toBe("save");
    expect(decideAppKey(key({ key: "F2" }))).toBe("rename");
  });

  it("ignores keys while the IME is composing", () => {
    expect(decideAppKey(key({ key: "n", ctrlKey: true, isComposing: true }))).toBeNull();
    expect(decideAppKey(key({ key: "s", ctrlKey: true, keyCode: 229 }))).toBeNull();
    expect(
      decideAppKey(key({ key: "F2", nativeEvent: { isComposing: true } })),
    ).toBeNull();
    expect(decideAppKey(key({ key: "f", ctrlKey: true, keyCode: 229 }))).toBeNull();
  });

  it("still maps repeated keys so the handler can block the native shortcut", () => {
    expect(decideAppKey(key({ key: "n", ctrlKey: true, repeat: true }))).toBe("new-note");
    expect(decideAppKey(key({ key: "s", ctrlKey: true, repeat: true }))).toBe("save");
    expect(decideAppKey(key({ key: "f", ctrlKey: true, repeat: true }))).toBe("focus-search");
    expect(decideAppKey(key({ key: "F2", repeat: true }))).toBe("rename");
  });

  it("does not override existing shortcuts or text-editing keys", () => {
    expect(decideAppKey(key({ key: "c", ctrlKey: true, altKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "n", ctrlKey: true, altKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "a", ctrlKey: true, altKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "Enter", ctrlKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "a", ctrlKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "c", ctrlKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "v", ctrlKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "x", ctrlKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "z", ctrlKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "n", ctrlKey: true, shiftKey: true }))).toBeNull();
    expect(decideAppKey(key({ key: "F2", shiftKey: true }))).toBeNull();
  });
});

describe("isEditableTarget", () => {
  it("treats typing fields as editable and buttons as not", () => {
    const input = document.createElement("input");
    const area = document.createElement("textarea");
    const select = document.createElement("select");
    const button = document.createElement("button");
    const check = document.createElement("input");
    check.type = "checkbox";
    expect(isEditableTarget(input)).toBe(true);
    expect(isEditableTarget(area)).toBe(true);
    expect(isEditableTarget(select)).toBe(true);
    expect(isEditableTarget(button)).toBe(false);
    expect(isEditableTarget(check)).toBe(false);
  });
});
