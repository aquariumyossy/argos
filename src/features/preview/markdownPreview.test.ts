import { describe, expect, it } from "vitest";
import {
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
});
