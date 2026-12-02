import { describe, expect, it } from "vitest";
import { applyComposerHeight, composerBox, composerCapPx } from "./composerSize";

describe("composer auto-grow", () => {
  it("caps at 35 percent of the viewport or 240px", () => {
    expect(composerCapPx(1000)).toBe(240);
    expect(composerCapPx(400)).toBe(140);
    expect(composerCapPx(200)).toBe(70);
  });

  it("grows with the content and does not shrink below the resting height", () => {
    expect(
      composerBox({ empty: false, scrollHeight: 100, minHeight: 72, viewportHeight: 1000 }),
    ).toEqual({ height: "100px", overflowY: "hidden" });
    expect(
      composerBox({ empty: false, scrollHeight: 40, minHeight: 72, viewportHeight: 1000 }),
    ).toEqual({ height: "72px", overflowY: "hidden" });
  });

  it("scrolls inside the cap once the content is taller", () => {
    expect(
      composerBox({ empty: false, scrollHeight: 400, minHeight: 72, viewportHeight: 1000 }),
    ).toEqual({ height: "240px", overflowY: "auto" });
    expect(
      composerBox({ empty: false, scrollHeight: 200, minHeight: 72, viewportHeight: 400 }),
    ).toEqual({ height: "140px", overflowY: "auto" });
  });

  it("clears the inline height when the value is empty", () => {
    expect(
      composerBox({ empty: true, scrollHeight: 400, minHeight: 72, viewportHeight: 1000 }),
    ).toEqual({ height: "", overflowY: "hidden" });
  });

  it("applies the grown height and resets it when the textarea is cleared", () => {
    const el = document.createElement("textarea");
    el.value = "1行目\n2行目\n3行目\n4行目";
    el.dataset.composerMinPx = "72";
    Object.defineProperty(el, "scrollHeight", {
      configurable: true,
      get() {
        return el.style.height === "auto" ? 180 : 0;
      },
    });
    applyComposerHeight(el, 1000);
    expect(el.style.height).toBe("180px");
    expect(el.style.overflowY).toBe("hidden");

    el.value = "あ".repeat(40);
    Object.defineProperty(el, "scrollHeight", {
      configurable: true,
      get() {
        return el.style.height === "auto" ? 480 : 0;
      },
    });
    applyComposerHeight(el, 800);
    expect(el.style.height).toBe("240px");
    expect(el.style.overflowY).toBe("auto");

    el.value = "";
    el.style.height = "240px";
    applyComposerHeight(el, 800);
    expect(el.style.height).toBe("");
    expect(el.style.overflowY).toBe("hidden");
    expect(el.dataset.composerMinPx).toBeUndefined();
  });
});
