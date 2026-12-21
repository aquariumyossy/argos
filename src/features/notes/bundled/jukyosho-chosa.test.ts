import { afterEach, describe, expect, it } from "vitest";
import memo from "./jukyosho-chosa.md?raw";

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

function renderReport(data: Record<string, unknown>) {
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

const base = {
  caseNumber: "令和8年(ハ)第1号",
  caseName: "貸金返還請求事件",
  nextDate: "令和8年2月1日",
  court: "〇〇簡易裁判所 御中",
  date: "令和8年1月10日",
  investigator: "利用者",
  relation: "本人",
  recipient: "被告",
  addressKind: "complaint",
  conclusion: "absent",
  investigatedAt: "令和8年1月9日",
  ampm: "午後",
  hour: "3",
  place: "調査場所",
  nameplate: "present",
  mailbox: "none",
  meter: "unknown",
};

afterEach(() => {
  document.documentElement.innerHTML = "<head></head><body></body>";
});

describe("residence investigation report template", () => {
  it("escapes hostile HTML in nameplateName and does not inject elements", () => {
    const hostile = '<img src=x onerror="window.__xss=1"><script>window.__xss=1</script>';
    renderReport({ ...base, nameplateName: hostile });
    const cell = document.getElementById("nameplate");
    expect(cell).toBeTruthy();
    expect(cell!.querySelector("img")).toBeNull();
    expect(cell!.querySelector("script")).toBeNull();
    expect(cell!.innerHTML).toContain("&lt;img");
    expect(cell!.innerHTML).toContain("&lt;script&gt;");
    expect(cell!.innerHTML).not.toContain("<img");
    expect(cell!.textContent).toContain(hostile);
    expect((window as unknown as { __xss?: number }).__xss).toBeUndefined();
  });
});
