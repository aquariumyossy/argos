import { describe, expect, it } from "vitest";
import { isSubagentWorking } from "./chatSubagent";

describe("isSubagentWorking", () => {
  it("detects child progress lines and ignores the parent delegate hint", () => {
    expect(isSubagentWorking({ toolHint: "delegate_subagent…" })).toBe(false);
    expect(isSubagentWorking({ toolHint: "サブエージェント（調査）…" })).toBe(true);
    expect(isSubagentWorking({ toolHint: "サブエージェント（調査）: search_index…" })).toBe(true);
    expect(isSubagentWorking({ status: "サブエージェント（作業）…" })).toBe(true);
  });

  it("is off for ordinary tools and empty progress", () => {
    expect(isSubagentWorking({ toolHint: "search_index…" })).toBe(false);
    expect(isSubagentWorking({ toolHint: "", status: "" })).toBe(false);
  });
});
