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

  it("keeps the narrow sidebar wide enough and caps header button text", () => {
    const narrow = routinesCss.slice(routinesCss.indexOf("@media (max-width: 760px)"));
    expect(narrow).toMatch(/grid-template-columns:\s*176px\s+minmax\(0,\s*1fr\)/);
    expect(narrow).not.toMatch(/grid-template-columns:\s*132px/);
    expect(narrow).toMatch(
      /\.routines-main-head \.routines-btn\s*\{[^}]*font-size:\s*min\(0\.85rem,\s*15px\)/s,
    );
    expect(routinesCss).toMatch(/\.routines-sidebar-head/);
    expect(routinesCss).toMatch(/\.routines-sidebar-foot/);
  });
});
