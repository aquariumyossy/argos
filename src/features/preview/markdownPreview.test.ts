import { describe, expect, it } from "vitest";
import { formatLegalMdHtml } from "../notes/legalMdFormat";
import {
  applyPreviewHighlights,
  findFormattedContentOffset,
  markdownPreviewKind,
  renderMarkdownHtml,
  scrollToTextOffset,
} from "./markdownPreview";
import { sanitizePreviewHtml } from "./sanitizePreviewHtml";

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

const ACTIVE_TAGS = [
  "script",
  "iframe",
  "object",
  "embed",
  "applet",
  "frame",
  "frameset",
  "link",
  "meta",
  "base",
  "style",
  "svg",
  "math",
  "form",
  "button",
  "video",
  "audio",
  "canvas",
  "noscript",
  "template",
].join(",");

/** `open` and `optimum` are real attributes, not event handlers. */
const NON_EVENT_ON_ATTRS = new Set(["open", "optimum"]);

function parsePreviewHtml(html: string): HTMLElement {
  const doc = new DOMParser().parseFromString(
    `<div id="root">${html}</div>`,
    "text/html",
  );
  const root = doc.getElementById("root");
  if (!root) throw new Error("missing root");
  return root;
}

function activeMarkup(root: ParentNode): string[] {
  const found: string[] = [];
  if (root.querySelector(ACTIVE_TAGS)) found.push("active tag");
  for (const el of root.querySelectorAll("*")) {
    for (const attr of el.attributes) {
      const name = attr.name.toLowerCase();
      if (name.startsWith("on") && !NON_EVENT_ON_ATTRS.has(name)) {
        found.push(`${el.tagName.toLowerCase()} ${name}`);
      }
      if (
        name === "href" ||
        name === "src" ||
        name === "srcset" ||
        name === "action" ||
        name === "formaction" ||
        name === "data"
      ) {
        const compact = attr.value.replace(/[\u0000-\u0020\u00a0]+/g, "").toLowerCase();
        if (compact.includes("javascript:")) found.push(`${name}=${attr.value}`);
        if (compact.startsWith("data:image/svg")) found.push(`${name} svg data`);
      }
    }
  }
  return found;
}

describe("markdown html sanitizer", () => {
  it("renders ordinary markdown", () => {
    const html = renderMarkdownHtml(
      [
        "# 見出し",
        "",
        "段落です。",
        "",
        "- 項目",
        "- **太字**",
        "",
        "| 列 | 値 |",
        "|---|---:|",
        "| A | 1 |",
        "",
        "`code`",
        "",
        "```js",
        "const x = 1;",
        "```",
        "",
        "[リンク](https://example.com/a)",
        "",
        "![図](https://example.com/a.png)",
        "",
        "![近](./pic.png)",
        "",
        "![埋込](data:image/png;base64,AA==)",
        "",
        "- **1** 本文です",
        "",
        "- [x] 済",
        "- [ ] 未",
        "",
        "https://example.com/docs",
      ].join("\n"),
    );
    const root = parsePreviewHtml(html);
    expect(activeMarkup(root)).toEqual([]);
    expect(root.querySelector("h1")?.textContent).toBe("見出し");
    expect(root.querySelector("strong")?.textContent).toBe("太字");
    expect(root.querySelector("th[align='right']")?.textContent).toBe("値");
    expect(root.querySelector("td[align='right']")?.textContent).toBe("1");
    expect(root.querySelector(".md-table-wrap table")).toBeTruthy();
    expect(root.querySelector("code.language-js")?.textContent).toContain("const x = 1");
    expect(root.querySelector("a[href='https://example.com/a']")?.textContent).toBe("リンク");
    expect(root.querySelector("img[src='https://example.com/a.png']")).toBeNull();
    expect(root.textContent).toContain("図");
    expect(root.querySelector("img[alt='近']")?.getAttribute("src")).toBe("./pic.png");
    expect(root.querySelector("img[alt='埋込']")?.getAttribute("src")).toBe(
      "data:image/png;base64,AA==",
    );
    expect(root.querySelector(".preview-article-no")?.textContent).toBe("1");
    expect(root.querySelector(".preview-article-body")?.textContent).toContain("本文です");
    const boxes = root.querySelectorAll("input[type='checkbox']");
    expect(boxes).toHaveLength(2);
    expect((boxes[0] as HTMLInputElement).checked).toBe(true);
    expect((boxes[1] as HTMLInputElement).checked).toBe(false);
    expect(root.textContent).toContain("https://example.com/docs");
  });

  it("keeps a rendered table when cleaning html", () => {
    const html = sanitizePreviewHtml(
      '<div class="md-table-wrap"><table><thead><tr><th align="right">値</th></tr></thead><tbody><tr><td align="right">1</td></tr></tbody></table></div>',
    );
    const root = parsePreviewHtml(html);
    expect(root.querySelector(".md-table-wrap th[align='right']")?.textContent).toBe("値");
    expect(root.querySelector("td[align='right']")?.textContent).toBe("1");
    expect(activeMarkup(root)).toEqual([]);
  });

  it("neutralizes scripts, event handlers, and javascript urls", () => {
    const html = formatLegalMdHtml(
      [
        "前文です。",
        "",
        "<script>alert(1)</script>",
        "",
        '<img src=x onerror="alert(1)">',
        "",
        "[クリック](javascript:alert(1))",
        "",
        "[大文字](JaVaScRiPt:alert(2))",
        "",
        '<a href=" javascript:alert(3)">空白</a>',
        "",
        '<iframe src="https://evil.example"></iframe>',
        "<object data=\"https://evil.example\"></object>",
        '<embed src="https://evil.example">',
        '<svg onload="alert(4)"><script>alert(5)</script></svg>',
        '<form action="javascript:alert(6)"><button onclick="alert(7)">送信</button></form>',
        '<img srcset="https://example.com/a.png 1x, javascript:alert(8) 2x" alt="srcset">',
        '<details open ontoggle="alert(9)"><summary>詳細</summary>中身</details>',
        '<noscript><img src=x onerror="alert(10)"></noscript>',
        '<input type="image" src="javascript:alert(12)" alt="image-input">',
        '<input type="hidden" name="tok" value="x">',
        "",
        "![図](javascript:alert(11))",
        "",
        "![svg](data:image/svg+xml;base64,PHN2ZyBvbmxvYWQ9YWxlcnQoMSk+PC9zdmc+)",
        "",
        "[安全](https://example.com/ok)",
        "",
        "後文です。",
      ].join("\n"),
    );
    const root = parsePreviewHtml(html);
    expect(activeMarkup(root)).toEqual([]);
    expect(root.querySelector("iframe, object, embed, svg, script, form, button")).toBeNull();
    expect(root.querySelector("input:not([type='checkbox'])")).toBeNull();
    expect(root.querySelector("img[alt='srcset']")).toBeNull();
    expect(root.querySelector("[srcset]")).toBeNull();
    expect(root.querySelector("img[src^='http']")).toBeNull();
    expect(root.textContent).toContain("srcset");
    expect(root.textContent).toContain("図");
    expect(root.textContent).toContain("svg");
    expect(root.querySelector("a[href='https://example.com/ok']")?.textContent).toBe("安全");
    const hrefs = [...root.querySelectorAll("a")].map((a) => a.getAttribute("href") ?? "");
    expect(hrefs.some((href) => href.toLowerCase().includes("javascript:"))).toBe(false);
    expect(root.textContent).toContain("前文です。");
    expect(root.textContent).toContain("クリック");
    expect(root.textContent).toContain("送信");
    expect(root.textContent).toContain("詳細");
    expect(root.textContent).toContain("中身");
    expect(root.textContent).toContain("後文です。");
    expect(html.toLowerCase()).not.toContain("<script");
    expect(html.toLowerCase()).not.toContain("onerror");
    expect(html.toLowerCase()).not.toContain("ontoggle");
    expect(html.toLowerCase()).not.toContain("javascript:");
  });

  it("does not throw when markdown clobbers getElementById", () => {
    const markdown = [
      "前文です。",
      "",
      '<img name="getElementById">',
      '<embed name="getElementById">',
      '<object name="getElementById"></object>',
      '<iframe name="getElementById"></iframe>',
      "",
      "# 見出し",
    ].join("\n");
    expect(() => renderMarkdownHtml(markdown)).not.toThrow();
    const root = parsePreviewHtml(renderMarkdownHtml(markdown));
    expect(root.textContent).toContain("前文です。");
    expect(root.querySelector("h1")?.textContent).toBe("見出し");
    expect(root.querySelector("embed, object, iframe")).toBeNull();
    expect(root.querySelector("[name='getElementById']")).toBeNull();
  });

  it("does not load remote or unc images and strips download", () => {
    const html = renderMarkdownHtml(
      [
        '![遠](https://example.com/a.png)',
        "",
        '![遠http](http://example.com/a.png)',
        "",
        '<img src="//evil.example/a.png" alt="proto">',
        "",
        '<img src="\\\\evil\\a.png" alt="unc">',
        "",
        "![近](./pic.png)",
        "",
        "![埋込](data:image/png;base64,AA==)",
        "",
        '<a href="https://example.com/file" download="x">保存</a>',
      ].join("\n"),
    );
    const root = parsePreviewHtml(html);
    expect(root.querySelector("img[src^='http'], img[src^='//'], img[src^='\\\\']")).toBeNull();
    expect(root.textContent).toContain("遠");
    expect(root.textContent).toContain("遠http");
    expect(root.textContent).toContain("proto");
    expect(root.textContent).toContain("unc");
    expect(root.querySelector("img[alt='近']")?.getAttribute("src")).toBe("./pic.png");
    expect(root.querySelector("img[alt='埋込']")?.getAttribute("src")).toBe(
      "data:image/png;base64,AA==",
    );
    const link = root.querySelector("a");
    expect(link?.getAttribute("href")).toBe("https://example.com/file");
    expect(link?.hasAttribute("download")).toBe(false);
    expect(html.toLowerCase()).not.toContain("download");
  });

  it("drops image maps, slash-backslash urls, and background images", () => {
    const html = renderMarkdownHtml(
      [
        '<map name="m"><area shape="default" href="https://evil.example/phish"></map>',
        '<img usemap="#m" src="data:image/png;base64,AA==" alt="図">',
        '<img src="/\\evil.example/x.png" alt="slash">',
        '<img src="./ok.png" srcset="/\\evil.example/x.png 1x" alt="set">',
        '<table><tr><td background="https://evil.example/b.png">セル</td></tr></table>',
      ].join("\n"),
    );
    const root = parsePreviewHtml(html);
    expect(root.querySelector("map, area")).toBeNull();
    expect(root.querySelector("[usemap]")).toBeNull();
    expect(root.querySelector("[background]")).toBeNull();
    expect(html.toLowerCase()).not.toContain("evil.example");
    expect(html.toLowerCase()).not.toContain("usemap");
    expect(html.toLowerCase()).not.toContain("background");
    expect(root.querySelector("img[alt='図']")?.getAttribute("src")).toBe(
      "data:image/png;base64,AA==",
    );
    expect(root.querySelector("img[alt='set']")?.getAttribute("src")).toBe("./ok.png");
    expect(root.querySelector("img[alt='set']")?.hasAttribute("srcset")).toBe(false);
    expect(root.textContent).toContain("slash");
    expect(root.textContent).toContain("セル");
    expect(root.querySelector("img[src*='evil']")).toBeNull();
  });

  it("keeps a script sample inside a code fence as text", () => {
    const html = renderMarkdownHtml("```\n<script>alert(1)</script>\n```\n");
    const root = parsePreviewHtml(html);
    expect(root.querySelector("script")).toBeNull();
    expect(root.querySelector("code")?.textContent).toContain("<script>alert(1)</script>");
    expect(activeMarkup(root)).toEqual([]);
  });

  it("still highlights hit words and scrolls to the next one", () => {
    const root = document.createElement("div");
    root.className = "preview-body";
    root.innerHTML = renderMarkdownHtml("甲の損害賠償。\n\n乙の損害賠償。");
    document.body.appendChild(root);
    const text = root.textContent ?? "";
    const first = text.indexOf("損害賠償");
    const second = text.indexOf("損害賠償", first + 1);
    expect(first).toBeGreaterThanOrEqual(0);
    expect(second).toBeGreaterThan(first);
    expect(scrollToTextOffset(root, first)).toBe(true);
    expect(scrollToTextOffset(root, second)).toBe(true);

    const highlights = new Map<string, { ranges: Range[] }>();
    const css = CSS as unknown as {
      highlights?: {
        set: (name: string, value: unknown) => void;
        delete: (name: string) => void;
      };
    };
    const previous = css.highlights;
    css.highlights = {
      set(name, value) {
        highlights.set(name, value as { ranges: Range[] });
      },
      delete(name) {
        highlights.delete(name);
      },
    };
    const HighlightFn = function Highlight(
      this: { ranges: Range[]; size: number },
      ...ranges: Range[]
    ) {
      this.ranges = ranges;
      this.size = ranges.length;
    } as unknown as typeof Highlight;
    const previousHighlight = globalThis.Highlight;
    globalThis.Highlight = HighlightFn;
    try {
      applyPreviewHighlights([root], ["損害賠償"]);
      const painted = highlights.get("argos-preview");
      expect(painted?.ranges.map((range) => range.toString())).toEqual([
        "損害賠償",
        "損害賠償",
      ]);
    } finally {
      css.highlights = previous;
      globalThis.Highlight = previousHighlight;
      root.remove();
    }
  });
});
