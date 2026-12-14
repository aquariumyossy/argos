import { describe, expect, it } from "vitest";
import { parseSettingConfirm } from "./settingConfirm";

describe("parseSettingConfirm", () => {
  it("reads the proposal and the id", () => {
    const parsed = parseSettingConfirm(
      "変更履歴の作成者を利用者に変更します。\n[[argos-setting]]\tabc-123",
    );
    expect(parsed).toEqual({
      id: "abc-123",
      line: "変更履歴の作成者を利用者に変更します。",
    });
  });

  it("ignores a notice without the marker", () => {
    expect(parseSettingConfirm("変更履歴の作成者を利用者にしました。")).toBeNull();
  });
});
