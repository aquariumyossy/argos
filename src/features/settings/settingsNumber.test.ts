import { describe, expect, it } from "vitest";
import {
  SETTINGS_NUMBER_BOUNDS,
  applyNumberDrafts,
  commitSettingsNumber,
  type SettingsNumberKey,
} from "./settingsNumber";

function defaults(): Record<SettingsNumberKey, number> {
  const row = {} as Record<SettingsNumberKey, number>;
  for (const key of Object.keys(SETTINGS_NUMBER_BOUNDS) as SettingsNumberKey[]) {
    row[key] = SETTINGS_NUMBER_BOUNDS[key].fallback;
  }
  return row;
}

describe("settings number bounds", () => {
  it.each(Object.entries(SETTINGS_NUMBER_BOUNDS))(
    "%s stays inside its bounds on blur and save",
    (_key, bound) => {
      expect(commitSettingsNumber("", bound)).toBe(bound.empty ?? bound.fallback);
      expect(commitSettingsNumber("   ", bound)).toBe(bound.empty ?? bound.fallback);
      expect(commitSettingsNumber("nope", bound)).toBe(bound.fallback);
      expect(commitSettingsNumber(String(bound.min - 1), bound)).toBe(bound.min);
      expect(commitSettingsNumber(String(bound.max + 1), bound)).toBe(bound.max);
      const mid = Math.min(bound.max, Math.max(bound.min, Math.round((bound.min + bound.max) / 2)));
      expect(commitSettingsNumber(String(mid), bound)).toBe(mid);
    },
  );

  it("keeps 0 for a cleared manual-sync interval and clamps a zero day count up to 1", () => {
    expect(commitSettingsNumber("", SETTINGS_NUMBER_BOUNDS.mailSyncIntervalSecs)).toBe(0);
    expect(commitSettingsNumber("0", SETTINGS_NUMBER_BOUNDS.mailSyncIntervalSecs)).toBe(0);
    expect(commitSettingsNumber("", SETTINGS_NUMBER_BOUNDS.calendarDaysBack)).toBe(0);
    expect(commitSettingsNumber("0", SETTINGS_NUMBER_BOUNDS.mailDaysBack)).toBe(1);
    expect(commitSettingsNumber("", SETTINGS_NUMBER_BOUNDS.mailDaysBack)).toBe(730);
  });

  it("lets a context-length edit pass through 120000, empty, and 2 before save clamps it", () => {
    const bound = SETTINGS_NUMBER_BOUNDS.llmMaxContextTokens;
    let draft = "120000";
    expect(commitSettingsNumber(draft, bound)).toBe(120_000);

    draft = "";
    expect(draft).toBe("");
    expect(commitSettingsNumber(draft, bound)).toBe(131_072);

    draft = "2";
    expect(draft).toBe("2");
    expect(commitSettingsNumber(draft, bound)).toBe(16_384);

    draft = "260000";
    expect(draft).toBe("260000");
    expect(commitSettingsNumber(draft, bound)).toBe(260_000);

    const base = { ...defaults(), llmMaxContextTokens: 120_000 };
    expect(applyNumberDrafts(base, { llmMaxContextTokens: "" }).llmMaxContextTokens).toBe(131_072);
    expect(applyNumberDrafts(base, { llmMaxContextTokens: "2" }).llmMaxContextTokens).toBe(16_384);
    expect(applyNumberDrafts(base, { llmMaxContextTokens: "260000" }).llmMaxContextTokens).toBe(
      260_000,
    );
    expect(applyNumberDrafts({ ...base, llmMaxContextTokens: 9_999_999 }, {}).llmMaxContextTokens).toBe(
      1_048_576,
    );
    expect(applyNumberDrafts({ ...base, fontSize: 99, maxResults: 0 }, {}).fontSize).toBe(24);
    expect(applyNumberDrafts({ ...base, fontSize: 99, maxResults: 0 }, {}).maxResults).toBe(1);
  });
});
