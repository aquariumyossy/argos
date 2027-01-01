import { describe, expect, it } from "vitest";
import { buildRoutineScopeOptions } from "./routineScopes";

describe("buildRoutineScopeOptions", () => {
  it("lists subfolders and mail folders and keeps a saved path", () => {
    const options = buildRoutineScopeOptions({
      scopes: [
        { path: "C:\\cases", label: "cases", isRoot: true },
        { path: "C:\\cases\\briefs", label: "briefs", isRoot: false },
      ],
      mailNames: ["受信トレイ"],
      savedPath: "C:\\cases\\archive",
    });
    expect(options.map((row) => row.path)).toEqual([
      "C:\\cases",
      "C:\\cases\\briefs",
      "mailfolder:受信トレイ",
      "C:\\cases\\archive",
    ]);
  });
});
