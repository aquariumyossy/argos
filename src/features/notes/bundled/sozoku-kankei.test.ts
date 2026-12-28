import { afterEach, describe, expect, it } from "vitest";
import memo from "./sozoku-kankei.md?raw";

function htmlFence(source: string): string {
  const normalized = source.replace(/\r\n/g, "\n");
  const start = normalized.indexOf("```html\n");
  const end = normalized.indexOf("\n```", start + 8);
  if (start < 0 || end < 0) throw new Error("html fence missing");
  return normalized.slice(start + 8, end);
}

function escapeJsonForScript(json: string): string {
  return json
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e")
    .replace(/&/g, "\\u0026");
}

function renderChart(data: Record<string, unknown>) {
  const html = htmlFence(memo).replace(
    "/*ARGOS_DATA*/",
    escapeJsonForScript(JSON.stringify(data)),
  );
  const parsed = new DOMParser().parseFromString(html, "text/html");
  const script = parsed.querySelector("script")?.textContent;
  if (!script) throw new Error("script missing");
  document.documentElement.innerHTML = parsed.documentElement.innerHTML;
  new Function(script)();
}

function box(id: string): HTMLElement {
  const el = document.querySelector(`[data-pid="${id}"]`);
  if (!(el instanceof HTMLElement)) throw new Error(`missing box ${id}`);
  return el;
}

function pos(id: string) {
  const el = box(id);
  return {
    x: parseFloat(el.style.left),
    y: parseFloat(el.style.top),
    w: el.offsetWidth || 132,
    h: el.offsetHeight || 72,
  };
}

function overlap(
  a: { x: number; y: number; w: number; h: number },
  b: { x: number; y: number; w: number; h: number },
) {
  return !(
    a.x + a.w <= b.x ||
    b.x + b.w <= a.x ||
    a.y + a.h <= b.y ||
    b.y + b.h <= a.y
  );
}

function siblingFamily(layout: "horizontal" | "vertical") {
  return {
    title: "相続関係図",
    decedent: "p1",
    date: "令和8年1月15日",
    author: "利用者",
    layout,
    persons: [
      {
        id: "p1",
        name: "被相続人",
        rel: "本人",
        kind: "dec",
        death: "令和7年12月1日",
        of: ["p6", "p7"],
      },
      { id: "p2", name: "配偶者", rel: "配偶者", role: "相続人" },
      { id: "p3", name: "長男", rel: "子", role: "相続人", of: ["p1", "p2"] },
      { id: "p4", name: "兄", rel: "兄", of: ["p6", "p7"], death: "令和2年5月5日" },
      { id: "p5", name: "甥", rel: "甥", of: "p4" },
      { id: "p6", name: "父", rel: "父", death: "平成10年8月8日" },
      { id: "p7", name: "母", rel: "母", death: "平成20年9月9日" },
    ],
    marriages: [
      { id: "m1", a: "p1", b: "p2" },
      { id: "m2", a: "p6", b: "p7" },
    ],
  };
}

afterEach(() => {
  document.documentElement.innerHTML = "<head></head><body></body>";
});

describe("inheritance chart template", () => {
  it("keeps a nephew nearer the sibling than the decedent in both layouts", () => {
    for (const layout of ["horizontal", "vertical"] as const) {
      renderChart(siblingFamily(layout));
      expect(document.getElementById("err")?.style.display).not.toBe("block");
      const decedent = pos("p1");
      const child = pos("p3");
      const sibling = pos("p4");
      const nephew = pos("p5");
      if (layout === "horizontal") {
        expect(Math.abs(nephew.y - sibling.y)).toBeLessThan(
          Math.abs(nephew.y - decedent.y),
        );
        expect(Math.abs(child.y - decedent.y)).toBeLessThan(
          Math.abs(nephew.y - decedent.y),
        );
        expect(nephew.x).toBeGreaterThan(decedent.x);
        expect(Math.abs(pos("p2").y - decedent.y - decedent.h)).toBeLessThan(40);
      } else {
        expect(Math.abs(nephew.x - sibling.x)).toBeLessThan(
          Math.abs(nephew.x - decedent.x),
        );
        expect(Math.abs(child.x - decedent.x)).toBeLessThan(
          Math.abs(nephew.x - decedent.x),
        );
        expect(nephew.y).toBeGreaterThan(decedent.y);
        expect(Math.abs(pos("p2").x - decedent.x - decedent.w)).toBeLessThan(48);
      }
      const ids = ["p1", "p2", "p3", "p4", "p5", "p6", "p7"];
      for (let i = 0; i < ids.length; i++) {
        for (let j = i + 1; j < ids.length; j++) {
          expect(overlap(pos(ids[i]), pos(ids[j])), `${ids[i]} ${ids[j]}`).toBe(
            false,
          );
        }
      }
    }
  });

  it("draws marriage notes, divorce, remarriage, and a dashed non-marital line", () => {
    renderChart({
      title: "相続関係図",
      decedent: "p1",
      author: "利用者",
      persons: [
        { id: "p1", name: "被相続人", rel: "本人", kind: "dec", death: "令和7年1月1日" },
        { id: "p2", name: "前妻", rel: "前妻" },
        { id: "p3", name: "後妻", rel: "配偶者", role: "相続人" },
        { id: "p4", name: "内縁の相手", rel: "内縁" },
        { id: "p5", name: "前妻の子", rel: "子", of: ["p1", "p2"] },
        { id: "p6", name: "後妻の子", rel: "子", of: ["p1", "p3"] },
      ],
      marriages: [
        { id: "m1", a: "p1", b: "p2", note: "離婚 平成20年" },
        { id: "m2", a: "p1", b: "p3", note: "平成22年婚姻" },
        { id: "m3", a: "p1", b: "p4", single: true, note: "内縁" },
      ],
    });
    expect(document.getElementById("err")?.style.display).not.toBe("block");
    const svg = document.getElementById("svg");
    expect(svg?.textContent).toContain("離婚 平成20年");
    expect(svg?.textContent).toContain("平成22年婚姻");
    expect(svg?.textContent).toContain("内縁");
    const dashed = [...(svg?.querySelectorAll("line") ?? [])].filter(
      (line) => line.getAttribute("stroke-dasharray") === "5 4",
    );
    expect(dashed.length).toBeGreaterThan(0);
    const familyA = svg?.querySelectorAll('[data-family="p1|p2"]') ?? [];
    const familyB = svg?.querySelectorAll('[data-family="p1|p3"]') ?? [];
    expect(familyA.length).toBeGreaterThan(0);
    expect(familyB.length).toBeGreaterThan(0);
  });

  it("does not prefix 没 onto 死亡 or 要確認, and ignores negative renunciation wording", () => {
    renderChart({
      decedent: "p1",
      persons: [
        {
          id: "p1",
          name: "被相続人",
          kind: "dec",
          birth: "要確認",
          death: "死亡",
        },
        {
          id: "p2",
          name: "長男",
          rel: "子",
          of: "p1",
          death: "要確認",
          role: "相続放棄していない",
        },
        {
          id: "p3",
          name: "二男",
          rel: "子",
          of: "p1",
          kind: "ren",
          role: "相続放棄",
        },
      ],
      marriages: [],
    });
    expect(box("p1").textContent).toContain("要確認");
    expect(box("p1").textContent).toContain("死亡");
    expect(box("p1").textContent).not.toContain("没 死亡");
    expect(box("p1").textContent).not.toContain("生 要確認");
    expect(box("p2").textContent).toContain("要確認");
    expect(box("p2").textContent).not.toContain("没 要確認");
    expect(box("p2").className).not.toContain("ren");
    expect(box("p3").className).toContain("ren");
  });

  it("renders addr and honseki in a supplementary table and shows the legend", () => {
    renderChart({
      decedent: "p1",
      persons: [
        {
          id: "p1",
          name: "被相続人",
          rel: "本人",
          kind: "dec",
          death: "令和7年1月1日",
          addr: "住所甲",
          honseki: "本籍甲",
        },
        { id: "p2", name: "配偶者", rel: "配偶者", addr: "住所乙" },
      ],
      marriages: [{ id: "m1", a: "p1", b: "p2" }],
    });
    const extra = document.getElementById("extra");
    expect(extra?.textContent).toContain("住所・本籍");
    expect(extra?.textContent).toContain("住所甲");
    expect(extra?.textContent).toContain("本籍甲");
    expect(extra?.textContent).toContain("住所乙");
    expect(document.getElementById("legend")?.textContent).toContain("太枠");
    expect(document.getElementById("legend")?.textContent).toContain("二重線");
    expect(document.getElementById("legend")?.textContent).toContain("点線");
  });

  it("keeps wrapped long text boxes from overlapping", () => {
    const proto = HTMLElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, "offsetHeight");
    Object.defineProperty(proto, "offsetHeight", {
      configurable: true,
      get() {
        if (this.classList?.contains("person")) {
          const text = this.textContent ?? "";
          return text.length > 40 ? 148 : 80;
        }
        return original?.get ? original.get.call(this) : 0;
      },
    });
    try {
      renderChart({
        decedent: "p1",
        layout: "horizontal",
        persons: [
          {
            id: "p1",
            name: "被相続人",
            kind: "dec",
            death: "令和7年1月1日",
            note: "長い注記".repeat(12),
          },
          {
            id: "p2",
            name: "配偶者",
            rel: "配偶者",
            note: "長い注記".repeat(12),
          },
          { id: "p3", name: "子", rel: "子", of: ["p1", "p2"] },
        ],
        marriages: [{ id: "m1", a: "p1", b: "p2" }],
      });
      expect(overlap(pos("p1"), pos("p2"))).toBe(false);
      expect(overlap(pos("p1"), pos("p3"))).toBe(false);
      expect(overlap(pos("p2"), pos("p3"))).toBe(false);
    } finally {
      if (original) Object.defineProperty(proto, "offsetHeight", original);
      else delete (proto as { offsetHeight?: unknown }).offsetHeight;
    }
  });

  it("places a large family of more than twenty persons without overlap", () => {
    const persons: Record<string, unknown>[] = [
      {
        id: "p1",
        name: "被相続人",
        kind: "dec",
        death: "令和7年1月1日",
      },
      { id: "p2", name: "配偶者", rel: "配偶者" },
    ];
    const marriages: Record<string, unknown>[] = [{ id: "m1", a: "p1", b: "p2" }];
    for (let i = 0; i < 10; i++) {
      const child = `c${i}`;
      persons.push({
        id: child,
        name: `子${i + 1}`,
        rel: "子",
        of: ["p1", "p2"],
      });
      persons.push({
        id: `g${i}`,
        name: `孫${i + 1}`,
        rel: "孫",
        of: child,
        death: "令和6年1月1日",
      });
    }
    expect(persons.length).toBeGreaterThan(20);
    renderChart({
      decedent: "p1",
      layout: "vertical",
      persons,
      marriages,
    });
    expect(document.querySelectorAll(".person")).toHaveLength(persons.length);
    const placed = persons.map((person) => pos(String(person.id)));
    for (let i = 0; i < placed.length; i++) {
      for (let j = i + 1; j < placed.length; j++) {
        expect(overlap(placed[i], placed[j])).toBe(false);
      }
    }
  });

  it("fails clearly on duplicate ids, missing decedent, bad refs, and cycles", () => {
    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec" },
        { id: "p1", name: "別人" },
      ],
    });
    expect(document.getElementById("err")?.textContent).toContain("重複");
    expect(document.getElementById("page")?.style.display).toBe("none");

    renderChart({
      persons: [{ id: "p1", name: "被相続人", kind: "dec" }],
    });
    expect(document.getElementById("err")?.textContent).toContain("decedent");

    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", of: "missing" },
      ],
    });
    expect(document.getElementById("err")?.textContent).toContain("存在しない");

    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", of: "p2" },
        { id: "p2", name: "子", of: "p1" },
      ],
    });
    expect(document.getElementById("err")?.textContent).toContain("循環");
  });

  it("warns without hiding the chart when death or representation data is thin", () => {
    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec" },
        { id: "p2", name: "長男", rel: "子", of: "p1" },
        {
          id: "p3",
          name: "孫",
          rel: "孫",
          of: "p2",
          role: "代襲相続人",
        },
        { id: "p9", name: "知人", rel: "知人" },
      ],
    });
    expect(document.getElementById("page")?.style.display).not.toBe("none");
    expect(document.getElementById("err")?.style.display).not.toBe("block");
    const warn = document.getElementById("warn")?.textContent ?? "";
    expect(warn).toContain("死亡日");
    expect(warn).toContain("代襲相続");
    expect(warn).toContain("p9");
    expect(document.querySelectorAll(".person")).toHaveLength(4);
  });
});
