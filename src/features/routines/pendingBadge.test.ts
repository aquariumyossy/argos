import { describe, expect, it } from "vitest";
import { pendingAriaLabel, pendingBadgeLabel } from "./pendingBadge";

describe("pendingBadgeLabel", () => {
  it("hides zero and caps at 9+", () => {
    expect(pendingBadgeLabel(0)).toBe("");
    expect(pendingBadgeLabel(1)).toBe("1");
    expect(pendingBadgeLabel(9)).toBe("9");
    expect(pendingBadgeLabel(10)).toBe("9+");
  });

  it("names the pending count for the sidebar button", () => {
    expect(pendingAriaLabel(0)).toBe("行動予定");
    expect(pendingAriaLabel(3)).toBe("行動予定（確認待ち 3）");
  });
});
