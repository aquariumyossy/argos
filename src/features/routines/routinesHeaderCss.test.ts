import { describe, expect, it } from "vitest";
import routinesCss from "./routines.css?raw";

describe("routines header actions", () => {
  it("keeps action buttons from shrinking or wrapping", () => {
    expect(routinesCss).toMatch(/\.routines-main-head-text\s*\{[^}]*min-width:\s*0/s);
    expect(routinesCss).toMatch(/\.routines-main-head \.routines-actions\s*\{[^}]*flex-shrink:\s*0/s);
    expect(routinesCss).toMatch(/\.routines-main-head \.routines-actions\s*\{[^}]*flex-wrap:\s*nowrap/s);
    expect(routinesCss).toMatch(/\.routines-main\s*\{[^}]*min-width:\s*0/s);
    expect(routinesCss).toMatch(/\.routines-main-head \.routines-btn\s*\{[^}]*white-space:\s*nowrap/s);
    expect(routinesCss).toMatch(/\.routines-main-head \.routines-btn\s*\{[^}]*font-size:\s*0\.85rem/s);
  });
});
