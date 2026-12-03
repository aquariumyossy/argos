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
});
