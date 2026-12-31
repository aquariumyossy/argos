import { describe, expect, it } from "vitest";
import previewCss from "./preview.css?raw";

describe("preview OCR skip reason", () => {
  it("wraps the skip reason instead of truncating it like a path", () => {
    const pathBlock = previewCss.match(/\.preview-path\s*\{[^}]+\}/)?.[0] ?? "";
    const skipBlock = previewCss.match(/\.preview-ocr-skip\s*\{[^}]+\}/)?.[0] ?? "";
    expect(pathBlock).toContain("white-space: nowrap");
    expect(pathBlock).toContain("text-overflow: ellipsis");
    expect(skipBlock).toContain("white-space: normal");
    expect(skipBlock).not.toContain("text-overflow: ellipsis");
    expect(skipBlock).not.toContain("nowrap");
  });

  it("keeps overflowing paragraph indents inside the page", () => {
    const page = previewCss.match(/\.office-page\s*\{[^}]+\}/)?.[0] ?? "";
    expect(page).toContain("overflow-x: hidden");
  });
});
