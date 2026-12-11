import { describe, expect, it } from "vitest";
import { noteIdFromArgosHref, renderAssistantMdHtml } from "./assistantMd";

const id = "01234567-89ab-4def-8123-456789abcdef";

describe("argos note links", () => {
  it("accepts only a bare note uuid", () => {
    expect(noteIdFromArgosHref(`argos://note/${id}`)).toBe(id);
    expect(noteIdFromArgosHref(`ARGOS://NOTE/${id.toUpperCase()}`)).toBe(id);
    expect(noteIdFromArgosHref(`  argos://note/${id}  `)).toBe(id);
    expect(noteIdFromArgosHref(`argos://note/${id}/extra`)).toBeNull();
    expect(noteIdFromArgosHref(`argos://note/${id}?x=1`)).toBeNull();
    expect(noteIdFromArgosHref(`argos://note/${id}#top`)).toBeNull();
    expect(noteIdFromArgosHref("argos://note/../secret")).toBeNull();
    expect(noteIdFromArgosHref("argos://note/n1")).toBeNull();
    expect(noteIdFromArgosHref("https://example.com")).toBeNull();
    expect(noteIdFromArgosHref("javascript:alert(1)")).toBeNull();
  });

  it("renders a note link as a button and leaves other links external", () => {
    const html = renderAssistantMdHtml(
      `[事件メモ](argos://note/${id}) と [外部](https://example.com/a) と [拒否](argos://note/../secret)`,
      new Set(),
    );
    expect(html).toContain(`data-argos-note="${id}"`);
    expect(html).toContain('class="md-note-link"');
    expect(html).not.toContain(`href="argos://note/${id}"`);
    expect(html).toContain('href="https://example.com/a"');
    expect(html).toContain('target="_blank"');
    expect(html).not.toContain("argos://note/../secret");
    expect(html).toContain("拒否");
  });

  it("does not turn embedded html or javascript links into active markup", () => {
    const html = renderAssistantMdHtml(
      [
        "前文",
        '<img src=x onerror="alert(1)">',
        "<script>alert(1)</script>",
        '<iframe src="https://evil.example"></iframe>',
        "",
        "[危険](javascript:alert(1))",
        "",
        "[安全](https://example.com/ok)",
        "",
        "```",
        "<script>alert(1)</script>",
        "```",
      ].join("\n"),
      new Set(),
    );
    const doc = new DOMParser().parseFromString(`<div id="root">${html}</div>`, "text/html");
    const root = doc.getElementById("root");
    expect(root?.querySelector("script, iframe, object, embed, img")).toBeNull();
    const hrefs = [...(root?.querySelectorAll("a") ?? [])].map(
      (a) => a.getAttribute("href") ?? "",
    );
    expect(hrefs).toContain("https://example.com/ok");
    expect(hrefs.some((href) => href.toLowerCase().includes("javascript:"))).toBe(false);
    for (const el of root?.querySelectorAll("*") ?? []) {
      for (const attr of el.attributes) {
        expect(attr.name.toLowerCase().startsWith("on")).toBe(false);
      }
    }
    expect(root?.textContent).toContain("前文");
    expect(root?.textContent).toContain("危険");
    expect(root?.querySelector("code")?.textContent).toContain("<script>alert(1)</script>");
  });
});
