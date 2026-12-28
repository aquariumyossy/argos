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

  it("does not warn that a living spouse lacks death for the decedent's own child", () => {
    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年12月1日" },
        { id: "p2", name: "配偶者", role: "相続人" },
        { id: "p3", name: "長男", role: "相続人", of: ["p1", "p2"] },
      ],
      marriages: [{ id: "m1", a: "p1", b: "p2", note: "昭和48年婚姻" }],
    });
    expect(document.getElementById("warn")?.textContent ?? "").not.toContain("代襲");
    expect(document.getElementById("warn")?.style.display).not.toBe("block");
  });

  it("does not treat non-heir phrasing as an heir", () => {
    for (const role of [
      "被相続人",
      "相続人ではない",
      "非相続人",
      "相続人でない",
      "相続人なし",
      "代襲相続人ではない",
      "相続人にならない",
      "相続人ではありません",
    ]) {
      renderChart({
        decedent: "p1",
        persons: [
          { id: "p1", name: "本人", kind: "dec", death: "令和7年1月1日" },
          { id: "p2", name: "長男", of: "p1" },
          { id: "p3", name: "孫", of: "p2", role },
        ],
      });
      expect(document.getElementById("warn")?.textContent ?? "", role).not.toContain(
        "代襲相続の前提",
      );
    }
  });

  it("keeps a tall chart readable on A4 and sends the address table to the next page", () => {
    const persons: Record<string, unknown>[] = [
      { id: "p1", name: "被相続人", kind: "dec", death: "令和7年1月1日", addr: "住所甲" },
    ];
    for (let i = 0; i < 18; i++) persons.push({ id: `c${i}`, name: `子${i}`, of: "p1" });
    renderChart({ decedent: "p1", layout: "horizontal", persons, marriages: [] });
    const wrap = document.getElementById("stageWrap");
    const stage = document.getElementById("stage");
    const scale = Number(wrap?.getAttribute("data-scale"));
    expect(scale).toBeGreaterThanOrEqual(0.62);
    expect(scale).toBeLessThan(1);
    const stageH = parseFloat(stage?.style.height ?? "0");
    const wrapH = parseFloat(wrap?.style.height ?? "0");
    expect(wrapH).toBeCloseTo(stageH * scale, 3);
    expect(document.getElementById("extra")?.textContent).toContain("住所甲");
    expect(htmlFence(memo)).toContain("break-before: page");
    expect(htmlFence(memo)).toContain("page-break-before: always");
  });

  it("keeps a small chart on one page when there is no address table", () => {
    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年1月1日" },
        { id: "p2", name: "配偶者", role: "相続人" },
      ],
      marriages: [{ id: "m1", a: "p1", b: "p2" }],
    });
    expect(Number(document.getElementById("stageWrap")?.getAttribute("data-scale"))).toBe(1);
    expect(document.getElementById("extra")?.childElementCount ?? 0).toBe(0);
  });

  it("starts a child branch on a non-adjacent marriage line", () => {
    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
        { id: "p2", name: "前妻" },
        { id: "p3", name: "後妻" },
        { id: "p4", name: "内縁の相手" },
        { id: "p5", name: "内縁の子", of: ["p1", "p4"] },
      ],
      marriages: [
        { id: "m1", a: "p1", b: "p2" },
        { id: "m2", a: "p1", b: "p3" },
        { id: "m3", a: "p1", b: "p4", single: true },
      ],
    });
    const marriageX = [...document.querySelectorAll('[data-marriage="m3"]')]
      .map((line) => Number(line.getAttribute("x1")))
      .concat(
        [...document.querySelectorAll('[data-marriage="m3"]')].map((line) =>
          Number(line.getAttribute("x2")),
        ),
      );
    const lane = Math.max(...marriageX);
    const childLines = [...document.querySelectorAll('[data-family="p1|p4"]')];
    expect(childLines.length).toBeGreaterThan(0);
    const startsOnLane = childLines.some(
      (line) =>
        Math.abs(Number(line.getAttribute("x1")) - lane) < 1 ||
        Math.abs(Number(line.getAttribute("x2")) - lane) < 1,
    );
    expect(startsOnLane).toBe(true);
  });

  it("draws unmarried and cross-generation parent lines without crossing other boxes", () => {
    const cases = [
      {
        decedent: "p1",
        persons: [
          { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "p2", name: "親甲" },
          { id: "p3", name: "親乙" },
          { id: "p4", name: "子", of: ["p2", "p3"] },
        ],
      },
      {
        decedent: "p1",
        persons: [
          { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "c1", name: "子", of: "p1", death: "令和6年" },
          { id: "g1", name: "養子", of: ["c1", "p1"] },
        ],
      },
    ];
    for (const data of cases) {
      renderChart(data);
      const boxes = [...document.querySelectorAll(".person")].map((el) => ({
        id: (el as HTMLElement).dataset.pid,
        ...pos((el as HTMLElement).dataset.pid ?? ""),
      }));
      for (const line of document.querySelectorAll("#svg line[data-family]")) {
        const x1 = Number(line.getAttribute("x1"));
        const y1 = Number(line.getAttribute("y1"));
        const x2 = Number(line.getAttribute("x2"));
        const y2 = Number(line.getAttribute("y2"));
        for (const box of boxes) {
          const horizontal = Math.abs(y1 - y2) < 0.5;
          const vertical = Math.abs(x1 - x2) < 0.5;
          const hit = horizontal
            ? y1 > box.y + 1 &&
              y1 < box.y + box.h - 1 &&
              Math.max(x1, x2) > box.x + 1 &&
              Math.min(x1, x2) < box.x + box.w - 1
            : vertical
              ? x1 > box.x + 1 &&
                x1 < box.x + box.w - 1 &&
                Math.max(y1, y2) > box.y + 1 &&
                Math.min(y1, y2) < box.y + box.h - 1
              : false;
          expect(hit, `${box.id} ${x1},${y1}-${x2},${y2}`).toBe(false);
        }
      }
    }
  });

  it("keeps an isolated family from overlapping the main tree", () => {
    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
        { id: "p2", name: "配偶者" },
        { id: "p3", name: "子", of: ["p1", "p2"] },
        { id: "x1", name: "知人" },
        { id: "x2", name: "知人の子", of: "x1" },
      ],
      marriages: [{ id: "m1", a: "p1", b: "p2" }],
    });
    const main = ["p1", "p2", "p3"].map(pos);
    const other = ["x1", "x2"].map(pos);
    for (const a of main) {
      for (const b of other) expect(overlap(a, b)).toBe(false);
    }
  });

  it("keeps a horizontal marriage note off the parent-child stem", () => {
    renderChart({
      decedent: "p1",
      layout: "horizontal",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
        { id: "p2", name: "配偶者" },
        { id: "p3", name: "子", of: ["p1", "p2"] },
      ],
      marriages: [{ id: "m1", a: "p1", b: "p2", note: "昭和48年婚姻" }],
    });
    const note = document.querySelector("[data-mnote]");
    expect(note?.textContent).toBe("昭和48年婚姻");
    const noteY = Number(note?.getAttribute("y"));
    const stem = [...document.querySelectorAll('[data-family="p1|p2"]')].find(
      (line) => line.getAttribute("y1") === line.getAttribute("y2"),
    );
    expect(stem).toBeTruthy();
    expect(Math.abs(noteY - Number(stem?.getAttribute("y1")))).toBeGreaterThan(4);
  });

  it("does not warn when one of two parents already has a death date", () => {
    renderChart({
      decedent: "p1",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年12月1日" },
        { id: "p2", name: "長男", death: "令和6年1月1日", of: "p1" },
        { id: "p3", name: "長男の妻" },
        { id: "p4", name: "孫", role: "代襲相続人", of: ["p2", "p3"] },
      ],
      marriages: [{ id: "m1", a: "p2", b: "p3" }],
    });
    expect(document.getElementById("warn")?.textContent ?? "").not.toContain("代襲相続の前提");
  });

  it("keeps vertical boxes inside the stage when spouses sit to the left", () => {
    renderChart({
      decedent: "p1",
      layout: "vertical",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
        { id: "p2", name: "子", of: "p1" },
        { id: "p3", name: "子の配偶者" },
        { id: "p4", name: "子の再婚相手" },
      ],
      marriages: [
        { id: "m1", a: "p2", b: "p3" },
        { id: "m2", a: "p2", b: "p4" },
      ],
    });
    for (const id of ["p1", "p2", "p3", "p4"]) {
      expect(pos(id).x, id).toBeGreaterThanOrEqual(0);
    }
  });

  it("places a grandchild after its parent even when the grandchild is listed first", () => {
    renderChart({
      decedent: "p1",
      layout: "vertical",
      persons: [
        { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
        { id: "g1", name: "孫", of: ["c1", "p1"] },
        { id: "c1", name: "子", of: "p1" },
      ],
    });
    expect(pos("c1").y).toBeGreaterThan(pos("p1").y);
    expect(pos("g1").y).toBeGreaterThan(pos("c1").y);
  });

  it("keeps long remarriage notes off person boxes and inside the stage", () => {
    for (const layout of ["horizontal", "vertical"] as const) {
      renderChart({
        decedent: "p1",
        layout,
        persons: [
          { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "p2", name: "前妻" },
          { id: "p3", name: "後妻" },
          { id: "p4", name: "前妻の子", of: ["p1", "p2"] },
          { id: "p5", name: "後妻の子", of: ["p1", "p3"] },
        ],
        marriages: [
          { id: "m1", a: "p1", b: "p2", note: "昭和48年婚姻・昭和60年離婚" },
          { id: "m2", a: "p1", b: "p3", note: "昭和62年婚姻" },
        ],
      });
      const notes = [...document.querySelectorAll("[data-mnote]")];
      expect(notes.length).toBeGreaterThan(0);
      const boxes = ["p1", "p2", "p3", "p4", "p5"].map((id) => ({ id, ...pos(id) }));
      for (const note of notes) {
        const text = note.textContent ?? "";
        const anchor = note.getAttribute("text-anchor") ?? "middle";
        const x = Number(note.getAttribute("x"));
        const y = Number(note.getAttribute("y"));
        const w = Math.max(20, text.length * 10);
        const left = anchor === "end" ? x - w : anchor === "start" ? x : x - w / 2;
        expect(left, text).toBeGreaterThanOrEqual(0);
        const band = { x: left, y: y - 11, w, h: 12 };
        for (const box of boxes) {
          expect(overlap(band, box), `${layout} ${text} ${box.id}`).toBe(false);
        }
      }
    }
  });

  it("routes vertical remarriage and grandchild adoption without crossing boxes", () => {
    const cases = [
      {
        layout: "vertical" as const,
        decedent: "p1",
        persons: [
          { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "p2", name: "前妻" },
          { id: "p3", name: "後妻" },
          { id: "p4", name: "前妻の子", of: ["p1", "p2"] },
          { id: "p5", name: "後妻の子", of: ["p1", "p3"] },
        ],
        marriages: [
          { id: "m1", a: "p1", b: "p2", note: "離婚" },
          { id: "m2", a: "p1", b: "p3" },
        ],
      },
      {
        layout: "horizontal" as const,
        decedent: "d",
        persons: [
          { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "c1", name: "子", of: "d" },
          { id: "cw", name: "子の配偶者" },
          { id: "g1", name: "孫養子", of: ["c1", "cw", "d"] },
        ],
        marriages: [{ id: "m1", a: "c1", b: "cw" }],
      },
      {
        layout: "vertical" as const,
        decedent: "d",
        persons: [
          { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "g1", name: "孫養子", of: ["d"] },
          { id: "c1", name: "子", of: "d" },
          { id: "cw", name: "子の配偶者" },
        ],
        marriages: [{ id: "m1", a: "c1", b: "cw" }],
      },
    ];
    for (const data of cases) {
      renderChart(data);
      const boxes = [...document.querySelectorAll(".person")].map((el) => ({
        id: (el as HTMLElement).dataset.pid,
        ...pos((el as HTMLElement).dataset.pid ?? ""),
      }));
      const families = new Map<string, Element[]>();
      for (const line of document.querySelectorAll("#svg line[data-family]")) {
        const key = line.getAttribute("data-family") ?? "";
        families.set(key, [...(families.get(key) ?? []), line]);
        const x1 = Number(line.getAttribute("x1"));
        const y1 = Number(line.getAttribute("y1"));
        const x2 = Number(line.getAttribute("x2"));
        const y2 = Number(line.getAttribute("y2"));
        for (const box of boxes) {
          const horizontal = Math.abs(y1 - y2) < 0.5;
          const vertical = Math.abs(x1 - x2) < 0.5;
          const hit = horizontal
            ? y1 > box.y + 1 &&
              y1 < box.y + box.h - 1 &&
              Math.max(x1, x2) > box.x + 1 &&
              Math.min(x1, x2) < box.x + box.w - 1
            : vertical
              ? x1 > box.x + 1 &&
                x1 < box.x + box.w - 1 &&
                Math.max(y1, y2) > box.y + 1 &&
                Math.min(y1, y2) < box.y + box.h - 1
              : false;
          expect(hit, `${data.layout} ${box.id} ${x1},${y1}-${x2},${y2}`).toBe(false);
        }
      }
      if (data.persons.some((person) => person.id === "p4")) {
        expect(families.has("p1|p2")).toBe(true);
        expect(families.has("p1|p3")).toBe(true);
      }
    }
  });

  it("keeps a three-parent grandchild adoption aligned for every person order", () => {
    const base = [
      { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
      { id: "c1", name: "子", of: "d" },
      { id: "cw", name: "子の配偶者" },
      { id: "g1", name: "孫養子", of: ["c1", "cw", "d"] },
    ];
    const orders: (typeof base)[] = [];
    const walk = (left: typeof base, acc: typeof base) => {
      if (!left.length) {
        orders.push(acc);
        return;
      }
      left.forEach((person, index) => {
        walk(
          left.filter((_, item) => item !== index),
          [...acc, person],
        );
      });
    };
    walk(base, []);
    expect(orders).toHaveLength(24);
    for (const layout of ["horizontal", "vertical"] as const) {
      for (const persons of orders) {
        renderChart({
          decedent: "d",
          layout,
          persons,
          marriages: [{ id: "m1", a: "c1", b: "cw" }],
        });
        const child = pos("c1");
        const spouse = pos("cw");
        const grandchild = pos("g1");
        const decedent = pos("d");
        if (layout === "vertical") {
          expect(Math.abs(child.y - spouse.y), persons.map((person) => person.id).join(",")).toBeLessThan(2);
          expect(child.y).toBeGreaterThan(decedent.y);
          expect(grandchild.y).toBeGreaterThan(child.y);
        } else {
          expect(Math.abs(child.x - spouse.x), persons.map((person) => person.id).join(",")).toBeLessThan(2);
          expect(child.x).toBeGreaterThan(decedent.x);
          expect(grandchild.x).toBeGreaterThan(child.x);
        }
        const marriage = [...document.querySelectorAll('[data-marriage="m1"]')];
        expect(marriage.length).toBeGreaterThan(0);
        const touches = marriage.some((line) => {
          const x1 = Number(line.getAttribute("x1"));
          const y1 = Number(line.getAttribute("y1"));
          const x2 = Number(line.getAttribute("x2"));
          const y2 = Number(line.getAttribute("y2"));
          const near = (box: { x: number; y: number; w: number; h: number }, x: number, y: number) =>
            x >= box.x - 1 && x <= box.x + box.w + 1 && y >= box.y - 1 && y <= box.y + box.h + 1;
          return (
            (near(child, x1, y1) || near(spouse, x1, y1)) &&
            (near(child, x2, y2) || near(spouse, x2, y2))
          );
        });
        expect(touches, `${layout} ${persons.map((person) => person.id).join(",")}`).toBe(true);
      }
    }
  });

  it("routes vertical lines below a taller box in the same generation", () => {
    const proto = HTMLElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, "offsetHeight");
    Object.defineProperty(proto, "offsetHeight", {
      configurable: true,
      get() {
        if (this.classList?.contains("person") && (this.textContent ?? "").includes("高い箱")) {
          return 140;
        }
        return original?.get ? original.get.call(this) : 72;
      },
    });
    try {
      const cases = [
        {
          decedent: "p1",
          layout: "vertical",
          persons: [
            { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
            { id: "p2", name: "前妻" },
            { id: "p3", name: "後妻" },
            { id: "tall", name: "高い箱", note: "高い箱" },
            { id: "p4", name: "前妻の子", of: ["p1", "p2"] },
            { id: "p5", name: "後妻の子", of: ["p1", "p3"] },
          ],
          marriages: [
            { id: "m1", a: "p1", b: "p2" },
            { id: "m2", a: "p1", b: "p3" },
            { id: "m3", a: "p2", b: "tall" },
          ],
        },
        {
          decedent: "d",
          layout: "vertical",
          persons: [
            { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
            { id: "c1", name: "子", of: "d" },
            { id: "cw", name: "子の配偶者" },
            { id: "tall", name: "高い箱", of: "d", note: "高い箱" },
            { id: "g1", name: "孫養子", of: ["c1", "cw", "d"] },
          ],
          marriages: [{ id: "m1", a: "c1", b: "cw" }],
        },
      ];
      for (const data of cases) {
        renderChart(data);
        expect(pos("tall").h).toBe(140);
        const boxes = [...document.querySelectorAll(".person")].map((el) => {
          const id = (el as HTMLElement).dataset.pid ?? "";
          return { id, ...pos(id) };
        });
        for (const line of document.querySelectorAll("#svg line")) {
          const x1 = Number(line.getAttribute("x1"));
          const y1 = Number(line.getAttribute("y1"));
          const x2 = Number(line.getAttribute("x2"));
          const y2 = Number(line.getAttribute("y2"));
          for (const box of boxes) {
            const horizontal = Math.abs(y1 - y2) < 0.5;
            const vertical = Math.abs(x1 - x2) < 0.5;
            const hit = horizontal
              ? y1 > box.y + 1 &&
                y1 < box.y + box.h - 1 &&
                Math.max(x1, x2) > box.x + 1 &&
                Math.min(x1, x2) < box.x + box.w - 1
              : vertical
                ? x1 > box.x + 1 &&
                  x1 < box.x + box.w - 1 &&
                  Math.max(y1, y2) > box.y + 1 &&
                  Math.min(y1, y2) < box.y + box.h - 1
                : false;
            expect(hit, `${data.decedent} ${box.id} ${x1},${y1}-${x2},${y2}`).toBe(false);
          }
        }
      }
    } finally {
      if (original) Object.defineProperty(proto, "offsetHeight", original);
      else delete (proto as { offsetHeight?: unknown }).offsetHeight;
    }
  });

  it("keeps distinct family lines from overlapping on the same stem", () => {
    const cases = [
      {
        decedent: "a0",
        persons: [
          { id: "a0", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "c1", name: "子", of: "a0" },
          { id: "cw", name: "子の配偶者" },
          { id: "g1", name: "孫養子", of: ["c1", "cw", "a0"] },
          { id: "g2", name: "孫", of: ["c1", "cw"] },
        ],
        marriages: [{ id: "m1", a: "c1", b: "cw" }],
      },
      {
        decedent: "p1",
        persons: [
          { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "p2", name: "前妻" },
          { id: "p3", name: "後妻" },
          { id: "c1", name: "子1", of: ["p1", "p2"] },
          { id: "c2", name: "子2", of: ["p1", "p2"] },
          { id: "c3", name: "子3", of: ["p1", "p3"] },
        ],
        marriages: [
          { id: "m1", a: "p1", b: "p2" },
          { id: "m2", a: "p1", b: "p3" },
        ],
      },
    ];
    for (const layout of ["horizontal", "vertical"] as const) {
      for (const data of cases) {
        renderChart({ ...data, layout });
        const lines = [...document.querySelectorAll("#svg line[data-family]")].map((line) => ({
          f: line.getAttribute("data-family") ?? "",
          x1: Number(line.getAttribute("x1")),
          y1: Number(line.getAttribute("y1")),
          x2: Number(line.getAttribute("x2")),
          y2: Number(line.getAttribute("y2")),
        }));
        if (data.decedent === "a0") {
          expect(lines.some((line) => line.f === "a0|c1|cw")).toBe(true);
          expect(lines.some((line) => line.f === "c1|cw")).toBe(true);
        }
        for (let i = 0; i < lines.length; i++) {
          for (let j = i + 1; j < lines.length; j++) {
            const a = lines[i];
            const b = lines[j];
            if (a.f === b.f) continue;
            const vertical =
              Math.abs(a.x1 - a.x2) < 0.5 &&
              Math.abs(b.x1 - b.x2) < 0.5 &&
              Math.abs(a.x1 - b.x1) < 0.5;
            const horizontal =
              Math.abs(a.y1 - a.y2) < 0.5 &&
              Math.abs(b.y1 - b.y2) < 0.5 &&
              Math.abs(a.y1 - b.y1) < 0.5;
            const overlapLen = vertical
              ? Math.min(Math.max(a.y1, a.y2), Math.max(b.y1, b.y2)) -
                Math.max(Math.min(a.y1, a.y2), Math.min(b.y1, b.y2))
              : horizontal
                ? Math.min(Math.max(a.x1, a.x2), Math.max(b.x1, b.x2)) -
                  Math.max(Math.min(a.x1, a.x2), Math.min(b.x1, b.x2))
                : 0;
            expect(overlapLen, `${layout} ${a.f} ${b.f}`).toBeLessThanOrEqual(1);
          }
        }
      }
    }
  });

  it("keeps an 18-person chart free of box penetrations and detached family lines", () => {
    const persons: Record<string, unknown>[] = [
      { id: "p1", name: "被相続人", kind: "dec", death: "令和7年12月1日", of: ["p8", "p9"] },
      { id: "p2", name: "配偶者", role: "相続人" },
      { id: "p3", name: "長男", role: "相続人", of: ["p1", "p2"] },
      { id: "p4", name: "長女", role: "相続人", of: ["p1", "p2"] },
      { id: "p5", name: "次男", role: "相続人", of: ["p1", "p2"] },
      { id: "p6", name: "長男の配偶者" },
      { id: "p7", name: "孫", of: ["p3", "p6"] },
      { id: "p8", name: "父", death: "平成10年8月8日" },
      { id: "p9", name: "母", death: "平成20年9月9日" },
      { id: "p10", name: "兄", of: ["p8", "p9"], death: "令和2年5月5日" },
      { id: "p11", name: "兄の配偶者" },
      { id: "p12", name: "甥", of: ["p10", "p11"] },
      { id: "p13", name: "姉", of: ["p8", "p9"] },
      { id: "p14", name: "姉の配偶者" },
      { id: "p15", name: "姪", of: ["p13", "p14"] },
      { id: "p16", name: "長女の配偶者" },
      { id: "p17", name: "長女の子", of: ["p4", "p16"] },
      { id: "p18", name: "次男の配偶者" },
    ];
    const marriages = [
      { id: "m1", a: "p1", b: "p2" },
      { id: "m2", a: "p3", b: "p6" },
      { id: "m3", a: "p8", b: "p9" },
      { id: "m4", a: "p10", b: "p11" },
      { id: "m5", a: "p13", b: "p14" },
      { id: "m6", a: "p4", b: "p16" },
      { id: "m7", a: "p5", b: "p18" },
    ];
    for (const layout of ["horizontal", "vertical"] as const) {
      renderChart({ decedent: "p1", layout, persons, marriages });
      const boxes = persons.map((person) => {
        const id = String(person.id);
        return { id, ...pos(id) };
      });
      const lines = [...document.querySelectorAll("#svg line")].map((line) => ({
        f: line.getAttribute("data-family") ?? "",
        x1: Number(line.getAttribute("x1")),
        y1: Number(line.getAttribute("y1")),
        x2: Number(line.getAttribute("x2")),
        y2: Number(line.getAttribute("y2")),
      }));
      for (const line of lines) {
        for (const box of boxes) {
          const horizontal = Math.abs(line.y1 - line.y2) < 0.5;
          const vertical = Math.abs(line.x1 - line.x2) < 0.5;
          const hit = horizontal
            ? line.y1 > box.y + 1 &&
              line.y1 < box.y + box.h - 1 &&
              Math.max(line.x1, line.x2) > box.x + 1 &&
              Math.min(line.x1, line.x2) < box.x + box.w - 1
            : vertical
              ? line.x1 > box.x + 1 &&
                line.x1 < box.x + box.w - 1 &&
                Math.max(line.y1, line.y2) > box.y + 1 &&
                Math.min(line.y1, line.y2) < box.y + box.h - 1
              : false;
          expect(hit, `${layout} ${box.id} ${line.x1},${line.y1}-${line.x2},${line.y2}`).toBe(false);
        }
      }
      const touches = (id: string) => {
        const box = pos(id);
        return lines.some((line) => {
          if (!line.f) return false;
          const near = (x: number, y: number) =>
            x >= box.x - 1 && x <= box.x + box.w + 1 && y >= box.y - 1 && y <= box.y + box.h + 1;
          return near(line.x1, line.y1) || near(line.x2, line.y2);
        });
      };
      for (const person of persons) {
        if (!person.of) continue;
        expect(touches(String(person.id)), `${layout} ${person.id}`).toBe(true);
      }
    }
  });

  it("routes a uniform vertical three-parent grandchild adoption around boxes", () => {
    renderChart({
      decedent: "d",
      layout: "vertical",
      persons: [
        { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
        { id: "s", name: "配偶者" },
        { id: "c1", name: "子", of: ["d", "s"] },
        { id: "cw", name: "子の配偶者" },
        { id: "g1", name: "孫養子", of: ["c1", "cw", "d"] },
      ],
      marriages: [
        { id: "m1", a: "d", b: "s" },
        { id: "m2", a: "c1", b: "cw" },
      ],
    });
    const boxes = ["d", "s", "c1", "cw", "g1"].map((id) => ({ id, ...pos(id) }));
    for (const line of document.querySelectorAll("#svg line")) {
      const x1 = Number(line.getAttribute("x1"));
      const y1 = Number(line.getAttribute("y1"));
      const x2 = Number(line.getAttribute("x2"));
      const y2 = Number(line.getAttribute("y2"));
      for (const box of boxes) {
        const horizontal = Math.abs(y1 - y2) < 0.5;
        const vertical = Math.abs(x1 - x2) < 0.5;
        const hit = horizontal
          ? y1 > box.y + 1 &&
            y1 < box.y + box.h - 1 &&
            Math.max(x1, x2) > box.x + 1 &&
            Math.min(x1, x2) < box.x + box.w - 1
          : vertical
            ? x1 > box.x + 1 &&
              x1 < box.x + box.w - 1 &&
              Math.max(y1, y2) > box.y + 1 &&
              Math.min(y1, y2) < box.y + box.h - 1
            : false;
        expect(hit, `${box.id} ${x1},${y1}-${x2},${y2}`).toBe(false);
      }
    }
  });

  it("routes a vertical grandchild line below taller spouses on both sides", () => {
    const proto = HTMLElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, "offsetHeight");
    Object.defineProperty(proto, "offsetHeight", {
      configurable: true,
      get() {
        const id = this.getAttribute?.("data-pid");
        if (id === "w1" || id === "w2") return 88;
        if (this.classList?.contains("person")) return 72;
        return original?.get ? original.get.call(this) : 72;
      },
    });
    try {
      renderChart({
        decedent: "d",
        layout: "vertical",
        persons: [
          { id: "w1", name: "前妻" },
          { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "w2", name: "後妻" },
          { id: "c1", name: "子", of: "d" },
          { id: "cw", name: "子の配偶者" },
          { id: "g1", name: "孫養子", of: ["c1", "cw", "d"] },
        ],
        marriages: [
          { id: "m1", a: "d", b: "w1" },
          { id: "m2", a: "d", b: "w2" },
          { id: "m3", a: "c1", b: "cw" },
        ],
      });
      expect(pos("w1").h).toBe(88);
      expect(pos("d").h).toBe(72);
      expect(pos("w2").h).toBe(88);
      const boxes = ["w1", "d", "w2", "c1", "cw", "g1"].map((id) => ({ id, ...pos(id) }));
      for (const line of document.querySelectorAll("#svg line")) {
        const x1 = Number(line.getAttribute("x1"));
        const y1 = Number(line.getAttribute("y1"));
        const x2 = Number(line.getAttribute("x2"));
        const y2 = Number(line.getAttribute("y2"));
        for (const box of boxes) {
          const horizontal = Math.abs(y1 - y2) < 0.5;
          const vertical = Math.abs(x1 - x2) < 0.5;
          const hit = horizontal
            ? y1 > box.y + 1 &&
              y1 < box.y + box.h - 1 &&
              Math.max(x1, x2) > box.x + 1 &&
              Math.min(x1, x2) < box.x + box.w - 1
            : vertical
              ? x1 > box.x + 1 &&
                x1 < box.x + box.w - 1 &&
                Math.max(y1, y2) > box.y + 1 &&
                Math.min(y1, y2) < box.y + box.h - 1
              : false;
          expect(hit, `${box.id} ${x1},${y1}-${x2},${y2}`).toBe(false);
        }
      }
    } finally {
      if (original) Object.defineProperty(proto, "offsetHeight", original);
      else delete (proto as { offsetHeight?: unknown }).offsetHeight;
    }
  });

  it("keeps tall-box vertical grandchild adoption clear for every person order", () => {
    const proto = HTMLElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, "offsetHeight");
    Object.defineProperty(proto, "offsetHeight", {
      configurable: true,
      get() {
        if (this.classList?.contains("person") && (this.textContent ?? "").includes("高い箱")) {
          return 140;
        }
        return original?.get ? original.get.call(this) : 72;
      },
    });
    const base = [
      { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
      { id: "c1", name: "子", of: "d" },
      { id: "cw", name: "子の配偶者" },
      { id: "tall", name: "高い箱", of: "d", note: "高い箱" },
      { id: "g1", name: "孫養子", of: ["c1", "cw", "d"] },
    ];
    const orders: (typeof base)[] = [];
    const walk = (left: typeof base, acc: typeof base) => {
      if (!left.length) {
        orders.push(acc);
        return;
      }
      left.forEach((person, index) => {
        walk(
          left.filter((_, item) => item !== index),
          [...acc, person],
        );
      });
    };
    walk(base, []);
    try {
      expect(orders).toHaveLength(120);
      for (const persons of orders) {
        renderChart({
          decedent: "d",
          layout: "vertical",
          persons,
          marriages: [{ id: "m1", a: "c1", b: "cw" }],
        });
        const boxes = persons.map((person) => ({ id: person.id, ...pos(person.id) }));
        for (const line of document.querySelectorAll("#svg line")) {
          const x1 = Number(line.getAttribute("x1"));
          const y1 = Number(line.getAttribute("y1"));
          const x2 = Number(line.getAttribute("x2"));
          const y2 = Number(line.getAttribute("y2"));
          for (const box of boxes) {
            const horizontal = Math.abs(y1 - y2) < 0.5;
            const vertical = Math.abs(x1 - x2) < 0.5;
            const hit = horizontal
              ? y1 > box.y + 1 &&
                y1 < box.y + box.h - 1 &&
                Math.max(x1, x2) > box.x + 1 &&
                Math.min(x1, x2) < box.x + box.w - 1
              : vertical
                ? x1 > box.x + 1 &&
                  x1 < box.x + box.w - 1 &&
                  Math.max(y1, y2) > box.y + 1 &&
                  Math.min(y1, y2) < box.y + box.h - 1
                : false;
            expect(hit, `${persons.map((person) => person.id).join(",")} ${box.id}`).toBe(false);
          }
        }
      }
    } finally {
      if (original) Object.defineProperty(proto, "offsetHeight", original);
      else delete (proto as { offsetHeight?: unknown }).offsetHeight;
    }
  });

  it("does not let an isolated person pull the main family bus downward", () => {
    renderChart({
      decedent: "d",
      layout: "vertical",
      persons: [
        { id: "d", name: "被相続人", kind: "dec", death: "令和7年" },
        { id: "c1", name: "子", of: "d" },
        { id: "iso", name: "知人" },
      ],
    });
    const boxes = ["d", "c1", "iso"].map((id) => ({ id, ...pos(id) }));
    for (const line of document.querySelectorAll("#svg line")) {
      const x1 = Number(line.getAttribute("x1"));
      const y1 = Number(line.getAttribute("y1"));
      const x2 = Number(line.getAttribute("x2"));
      const y2 = Number(line.getAttribute("y2"));
      for (const box of boxes) {
        const horizontal = Math.abs(y1 - y2) < 0.5;
        const vertical = Math.abs(x1 - x2) < 0.5;
        const hit = horizontal
          ? y1 > box.y + 1 &&
            y1 < box.y + box.h - 1 &&
            Math.max(x1, x2) > box.x + 1 &&
            Math.min(x1, x2) < box.x + box.w - 1
          : vertical
            ? x1 > box.x + 1 &&
              x1 < box.x + box.w - 1 &&
              Math.max(y1, y2) > box.y + 1 &&
              Math.min(y1, y2) < box.y + box.h - 1
            : false;
        expect(hit, `${box.id} ${x1},${y1}-${x2},${y2}`).toBe(false);
      }
    }
  });

  it("does not gray uncertain or negative renunciation wording", () => {
    for (const role of [
      "相続放棄しなかった",
      "相続放棄の事実はない",
      "相続放棄は無い",
      "相続放棄（未確認）",
      "相続放棄を検討中",
      "相続放棄を撤回",
    ]) {
      renderChart({
        decedent: "p1",
        persons: [
          { id: "p1", name: "被相続人", kind: "dec", death: "令和7年" },
          { id: "p2", name: "子", of: "p1", role },
        ],
      });
      expect(box("p2").className, role).not.toContain("ren");
    }
  });
});
