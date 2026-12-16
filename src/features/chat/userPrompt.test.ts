import { describe, expect, it } from "vitest";
import {
  PROMPT_COLLAPSE_CHAR_LIMIT,
  PROMPT_COLLAPSE_LINE_LIMIT,
  promptIsLong,
} from "./userPrompt";

describe("long user prompts", () => {
  it("leaves a short prompt fully visible", () => {
    expect(promptIsLong("解除はできますか？")).toBe(false);
    expect(promptIsLong("一行\n二行\n三行")).toBe(false);
    expect(promptIsLong("あ".repeat(PROMPT_COLLAPSE_CHAR_LIMIT))).toBe(false);
    const six = Array.from({ length: PROMPT_COLLAPSE_LINE_LIMIT }, () => "行").join("\n");
    expect(promptIsLong(six)).toBe(false);
  });

  it("collapses past six lines or a line that would wrap past that height", () => {
    const seven = Array.from({ length: PROMPT_COLLAPSE_LINE_LIMIT + 1 }, () => "行").join("\n");
    expect(promptIsLong(seven)).toBe(true);
    expect(promptIsLong("あ".repeat(PROMPT_COLLAPSE_CHAR_LIMIT + 1))).toBe(true);
    expect(promptIsLong(`  ${"あ".repeat(PROMPT_COLLAPSE_CHAR_LIMIT + 1)}  `)).toBe(true);
  });
});
