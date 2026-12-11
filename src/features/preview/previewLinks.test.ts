import { openUrl } from "@tauri-apps/plugin-opener";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { externalPreviewUrl, handlePreviewLinkClick } from "./previewLinks";

vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: vi.fn(async () => {}),
}));

function click(html: string) {
  const root = document.createElement("div");
  root.innerHTML = html;
  document.body.appendChild(root);
  const event = new MouseEvent("click", { bubbles: true, cancelable: true });
  let prevented = false;
  root.addEventListener("click", (native) => {
    prevented = native.defaultPrevented;
    handlePreviewLinkClick(native);
    prevented = native.defaultPrevented;
  });
  root.querySelector("a, span")?.dispatchEvent(event);
  root.remove();
  return { prevented, event };
}

describe("preview links", () => {
  beforeEach(() => {
    vi.mocked(openUrl).mockClear();
  });

  it("opens http and https in the external browser", () => {
    expect(externalPreviewUrl("https://example.com/a")).toBe("https://example.com/a");
    expect(externalPreviewUrl("  http://example.com/b  ")).toBe("http://example.com/b");
    const https = click('<a href="https://example.com/a">外部</a>');
    expect(https.prevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("https://example.com/a");
    vi.mocked(openUrl).mockClear();
    const http = click('<p>前文 <a href="http://example.com/b"><em>中</em></a></p>');
    expect(http.prevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("http://example.com/b");
  });

  it("blocks javascript, mailto, and relative links without navigating", () => {
    expect(externalPreviewUrl("javascript:alert(1)")).toBeNull();
    expect(externalPreviewUrl("mailto:a@b.c")).toBeNull();
    expect(externalPreviewUrl("./local.md")).toBeNull();
    expect(externalPreviewUrl("//evil.example/a")).toBeNull();
    for (const href of [
      "javascript:alert(1)",
      "JaVaScRiPt:alert(1)",
      "mailto:a@b.c",
      "./local.md",
      "//evil.example/a",
    ]) {
      vi.mocked(openUrl).mockClear();
      const result = click(`<a href="${href}">x</a>`);
      expect(result.prevented).toBe(true);
      expect(openUrl).not.toHaveBeenCalled();
    }
  });
});
