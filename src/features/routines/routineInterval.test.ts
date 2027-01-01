import { describe, expect, it } from "vitest";
import { commitRoutineIntervalMinutes } from "./routineInterval";

describe("commitRoutineIntervalMinutes", () => {
  it("rounds and clamps only as a committed value", () => {
    expect(commitRoutineIntervalMinutes("1.6")).toBe(2);
    expect(commitRoutineIntervalMinutes("0")).toBe(1);
    expect(commitRoutineIntervalMinutes("2000")).toBe(1440);
    expect(commitRoutineIntervalMinutes("")).toBe(30);
    expect(commitRoutineIntervalMinutes("", 60)).toBe(60);
    expect(commitRoutineIntervalMinutes("45")).toBe(45);
  });
});
