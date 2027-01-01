import { describe, expect, it } from "vitest";
import { isSubagentWorking } from "./chatSubagent";

describe("isSubagentWorking", () => {
  it("detects the parent delegate hint and child progress lines", () => {
    expect(isSubagentWorking({ toolHint: "delegate_subagent…" })).toBe(true);
    expect(isSubagentWorking({ toolHint: "サブエージェント（調査）…" })).toBe(true);
    expect(isSubagentWorking({ toolHint: "サブエージェント（調査）: search_index…" })).toBe(true);
    expect(isSubagentWorking({ status: "サブエージェント（作業）…" })).toBe(true);
  });

  it("is off for ordinary tools and empty progress", () => {
    expect(isSubagentWorking({ toolHint: "search_index…" })).toBe(false);
    expect(isSubagentWorking({ toolHint: "", status: "" })).toBe(false);
  });
});
