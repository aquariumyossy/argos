import { openUrl } from "@tauri-apps/plugin-opener";
import { render } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { PreviewBody } from "./PreviewBody";
import type { SearchHit } from "./types";

vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: vi.fn(async () => {}),
}));

function hit(path: string, previewText: string): SearchHit {
  return {
    id: "u1",
    title: "文書",
    snippet: "",
    path,
    score: 1,
    source: "remote",
    previewText,
  };
}

function clickLink(container: HTMLElement, type: "click" | "auxclick") {
  const link = container.querySelector("a");
  expect(link).toBeTruthy();
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: type === "auxclick" ? 1 : 0 });
  link?.dispatchEvent(event);
  return event;
}

describe("preview body link clicks", () => {
  beforeEach(() => {
    vi.mocked(openUrl).mockClear();
  });

  it("opens a markdown link outside the webview", () => {
    const { container } = render(
      <PreviewBody
        hit={hit("C:/docs/メモ.md", "[外部](https://example.com/md)")}
        query=""
      />,
    );
    const event = clickLink(container, "click");
    expect(event.defaultPrevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("https://example.com/md");
    vi.mocked(openUrl).mockClear();
    const middle = clickLink(container, "auxclick");
    expect(middle.defaultPrevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("https://example.com/md");
  });

  it("opens a link in the json html view outside the webview", () => {
    const { container } = render(
      <PreviewBody
        hit={hit(
          "C:/docs/判例.json",
          "# 第一条\n\n[法令](https://example.com/law)\n",
        )}
        query=""
      />,
    );
    const event = clickLink(container, "click");
    expect(event.defaultPrevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("https://example.com/law");
    vi.mocked(openUrl).mockClear();
    const middle = clickLink(container, "auxclick");
    expect(middle.defaultPrevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("https://example.com/law");
  });

  it("opens a mailto link from the markdown body", () => {
    const { container } = render(
      <PreviewBody
        hit={hit("C:/docs/メモ.md", "[メール](mailto:a@b.c)")}
        query=""
      />,
    );
    const event = clickLink(container, "click");
    expect(event.defaultPrevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("mailto:a@b.c");
    vi.mocked(openUrl).mockClear();
    const middle = clickLink(container, "auxclick");
    expect(middle.defaultPrevented).toBe(true);
    expect(openUrl).toHaveBeenCalledWith("mailto:a@b.c");
  });
});