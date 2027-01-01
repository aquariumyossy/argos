import { describe, expect, it } from "vitest";
import styles from "./styles.css?raw";

describe("shared look tokens", () => {
  it("centralizes colour, radius, selection, and the four button kinds", () => {
    expect(styles).toContain("--radius-md:");
    expect(styles).toContain("--select-bg:");
    expect(styles).toContain("::selection");
    expect(styles).toContain(".btn-primary");
    expect(styles).toContain(".btn-secondary");
    expect(styles).toContain(".btn-text");
    expect(styles).toContain(".btn-danger");
    expect(styles).toContain("min-height: var(--btn-min)");
  });
});
