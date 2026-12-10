import { describe, expect, it } from "vitest";
import {
  applyPreviewHighlights,
  findFormattedContentOffset,
  markdownPreviewKind,
  scrollToTextOffset,
} from "./markdownPreview";

describe("markdown preview page", () => {
  it("uses one page for a loaded local file and chunks otherwise", () => {
    expect(markdownPreviewKind(false, null)).toBe("pending");
    expect(markdownPreviewKind(false, { tooLarge: false })).toBe("page");
    expect(markdownPreviewKind(false, { tooLarge: true })).toBe("chunks");
    expect(markdownPreviewKind(true, { tooLarge: false })).toBe("chunks");
  });

  it("finds a search hit inside the full document", () => {
    const full = "# 契約\n\n第一条 前文です。\n\n第二条 損害賠償の定め。";
    const offset = findFormattedContentOffset(
      full,
      "第二条 損害賠償の定め。",
      "損害賠償",
    );
    expect(offset).toBeGreaterThan(0);
    expect(full.slice(offset)).toContain("損害賠償");
  });

  it("scrolls to the hit offset in the rendered page", () => {
    const root = document.createElement("div");
    root.innerHTML = "<p>前文です。</p><p>損害賠償の定め。</p>";
    document.body.appendChild(root);
    const offset = (root.textContent ?? "").indexOf("損害賠償");
    expect(scrollToTextOffset(root, offset)).toBe(true);
    expect(scrollToTextOffset(root, -1)).toBe(false);
    root.remove();
  });

  it("stops collecting highlights after a few hundred matches", () => {
    const root = document.createElement("div");
    root.className = "preview-body";
    root.textContent = Array.from({ length: 400 }, () => "契約").join(" ");
    document.body.appendChild(root);
    const highlights = new Map<string, unknown>();
    const css = CSS as unknown as {
      highlights?: { set: (name: string, value: unknown) => void; delete: (name: string) => void };
    };
    const previous = css.highlights;
    css.highlights = {
      set(name, value) {
        highlights.set(name, value);
      },
      delete(name) {
        highlights.delete(name);
      },
    };
    const HighlightFn = function Highlight(this: { size: number }, ...ranges: unknown[]) {
      this.size = ranges.length;
    } as unknown as typeof Highlight;
    const previousHighlight = globalThis.Highlight;
    globalThis.Highlight = HighlightFn;
    applyPreviewHighlights([root], ["契約"]);
    const painted = highlights.get("argos-preview") as { size: number } | undefined;
    expect(painted?.size).toBe(200);
    css.highlights = previous;
    globalThis.Highlight = previousHighlight;
    root.remove();
  });
});
