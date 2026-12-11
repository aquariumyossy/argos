import { openUrl } from "@tauri-apps/plugin-opener";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { externalPreviewUrl, handlePreviewLinkClick } from "./previewLinks";

vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: vi.fn(async () => {}),
}));

function fire(
  html: string,
  type: "click" | "auxclick",
  init?: MouseEventInit,
  selector = "a, area",
) {
  const root = document.createElement("div");
  root.innerHTML = html;
  document.body.appendChild(root);
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    ...init,
  });
  let prevented = false;
  root.addEventListener(type, (native) => {
    handlePreviewLinkClick(native);
    prevented = native.defaultPrevented;
  });
  root.querySelector(selector)?.dispatchEvent(event);
  root.remove();
  return { prevented };
}

function click(html: string, init?: MouseEventInit, selector?: string) {
  return fire(html, "click", init, selector);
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

  it("treats area clicks like links and cancels modified and middle clicks", () => {
    const area = click(
      '<map name="m"><area href="https://evil.example/phish"></map>',
      undefined,
      "area",
    );
    expect(area.prevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("https://evil.example/phish");

    for (const init of [
      { ctrlKey: true },
      { shiftKey: true },
      { metaKey: true },
    ]) {
      vi.mocked(openUrl).mockClear();
      const modified = click('<a href="https://example.com/a">外部</a>', init);
      expect(modified.prevented).toBe(true);
      expect(openUrl).toHaveBeenCalledWith("https://example.com/a");
    }

    vi.mocked(openUrl).mockClear();
    const middle = fire(
      '<a href="https://example.com/a">外部</a>',
      "auxclick",
      { button: 1 },
    );
    expect(middle.prevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("https://example.com/a");

    vi.mocked(openUrl).mockClear();
    const scriptArea = click(
      '<area href="javascript:alert(1)">',
      undefined,
      "area",
    );
    expect(scriptArea.prevented).toBe(true);
    expect(openUrl).not.toHaveBeenCalled();
  });
});
