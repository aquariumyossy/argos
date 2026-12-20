import { describe, expect, it } from "vitest";
import {
  CHAT_PREVIEW_NARROW_WIDTH,
  PREVIEW_CHAT_MIN,
  PREVIEW_PANE_DEFAULT,
  PREVIEW_PANE_MAX_RATIO,
  PREVIEW_PANE_MIN,
  previewPaneMaxWidth,
  chatGridColumns,
  clampPreviewPaneWidth,
  emptyOutputWatch,
  findOutputFile,
  loadPreviewPaneWidth,
  noteOutputBaseline,
  outputFileNames,
  primeOutputWatch,
  shouldAutoOpenPreview,
  sidebarCollapseForOpen,
  takeFreshOutputNames,
} from "./chatPreviewPane";

describe("chat preview pane state", () => {
  it("does not auto-open files that were already in the thread", () => {
    const primed = primeOutputWatch("thread-a", ["契約メモ.docx", "売上集計.xlsx"]);
    const next = takeFreshOutputNames(primed, "thread-a", [
      "契約メモ.docx",
      "売上集計.xlsx",
    ]);
    expect(next.fresh).toEqual([]);
    expect(next.watch).toBe(primed);
  });

  it("opens only names that appear after the baseline, once", () => {
    const primed = primeOutputWatch("thread-a", ["契約メモ.docx"]);
    const first = takeFreshOutputNames(primed, "thread-a", [
      "契約メモ.docx",
      "手数料.html",
      "売上集計.xlsx",
    ]);
    expect(first.fresh).toEqual(["手数料.html", "売上集計.xlsx"]);
    const again = takeFreshOutputNames(first.watch, "thread-a", [
      "契約メモ.docx",
      "手数料.html",
      "売上集計.xlsx",
    ]);
    expect(again.fresh).toEqual([]);
  });

  it("keeps the baseline when the same thread reloads and resets on a switch", () => {
    const primed = primeOutputWatch("thread-a", ["契約メモ.docx"]);
    expect(noteOutputBaseline(primed, "thread-a", ["手数料.html"])).toBe(primed);
    const switched = noteOutputBaseline(primed, "thread-b", ["別紙.docx"]);
    expect(switched.threadId).toBe("thread-b");
    expect(
      takeFreshOutputNames(switched, "thread-b", ["別紙.docx", "追加.xlsx"]).fresh,
    ).toEqual(["追加.xlsx"]);
    expect(takeFreshOutputNames(primed, "thread-b", ["別紙.docx"]).fresh).toEqual([]);
    expect(takeFreshOutputNames(emptyOutputWatch(), "thread-a", ["契約メモ.docx"]).fresh).toEqual(
      [],
    );
  });

  it("auto-opens at 1060px and collapses the list only for a manual open below that", () => {
    expect(shouldAutoOpenPreview(CHAT_PREVIEW_NARROW_WIDTH)).toBe(true);
    expect(shouldAutoOpenPreview(CHAT_PREVIEW_NARROW_WIDTH - 1)).toBe(false);
    expect(shouldAutoOpenPreview(Number.NaN)).toBe(false);
    expect(sidebarCollapseForOpen(CHAT_PREVIEW_NARROW_WIDTH - 1, true)).toBe(true);
    expect(sidebarCollapseForOpen(CHAT_PREVIEW_NARROW_WIDTH, true)).toBe(false);
    expect(sidebarCollapseForOpen(800, false)).toBe(false);
  });

  it("lists each output name once and finds it without a path", () => {
    const cards = new Map([
      ["a", [{ name: "契約メモ.docx" }]],
      ["b", [{ name: "契約メモ.DOCX" }, { name: "手数料.html" }]],
    ]);
    expect(outputFileNames(cards)).toEqual(["契約メモ.docx", "手数料.html"]);
    expect(findOutputFile(cards, "手数料.html")?.name).toBe("手数料.html");
    expect(findOutputFile(cards, "../手数料.html")).toBeNull();
  });

  it("clamps the stored pane width and builds the chat grid", () => {
    expect(PREVIEW_PANE_MAX_RATIO).toBe(0.75);
    expect(loadPreviewPaneWidth(null)).toBe(PREVIEW_PANE_DEFAULT);
    expect(loadPreviewPaneWidth("nope")).toBe(PREVIEW_PANE_DEFAULT);
    expect(loadPreviewPaneWidth("80")).toBe(PREVIEW_PANE_MIN);
    expect(loadPreviewPaneWidth("900")).toBe(900);
    expect(clampPreviewPaneWidth(500, 800)).toBe(500);
    expect(clampPreviewPaneWidth(700, 800)).toBe(600);
    expect(clampPreviewPaneWidth(2000, 1600)).toBe(1200);
    expect(clampPreviewPaneWidth(900, 1000)).toBe(750);
    expect(PREVIEW_CHAT_MIN).toBe(280);
    expect(
      previewPaneMaxWidth(1100, { sidebarWidth: 220, sidebarCollapsed: false }),
    ).toBe(590);
    expect(
      clampPreviewPaneWidth(819, 1100, { sidebarWidth: 220, sidebarCollapsed: false }),
    ).toBe(590);
    expect(
      clampPreviewPaneWidth(825, 1100, { sidebarWidth: 360, sidebarCollapsed: false }),
    ).toBe(450);
    expect(
      clampPreviewPaneWidth(1080, 1440, { sidebarWidth: 420, sidebarCollapsed: false }),
    ).toBe(730);
    expect(
      clampPreviewPaneWidth(900, 1070, { sidebarWidth: 220, sidebarCollapsed: false }),
    ).toBe(560);
    expect(
      previewPaneMaxWidth(1600, { sidebarWidth: 220, sidebarCollapsed: false }),
    ).toBe(1090);
    expect(
      clampPreviewPaneWidth(700, 1000, { sidebarWidth: 220, sidebarCollapsed: false }),
    ).toBe(490);
    expect(
      clampPreviewPaneWidth(700, 1920, { sidebarWidth: 220, sidebarCollapsed: false }),
    ).toBe(700);
    expect(
      clampPreviewPaneWidth(700, 960, { sidebarWidth: 220, sidebarCollapsed: false }),
    ).toBe(450);
    expect(
      clampPreviewPaneWidth(700, 1280, { sidebarWidth: 418, sidebarCollapsed: false }),
    ).toBe(572);
    expect(
      clampPreviewPaneWidth(900, 560, { sidebarWidth: 220, sidebarCollapsed: true }),
    ).toBe(275);
    expect(560 - 5 - 275).toBe(PREVIEW_CHAT_MIN);
    expect(
      chatGridColumns({ sidebarWidth: 220, sidebarCollapsed: false, paneWidth: null }),
    ).toBe("220px 5px minmax(0, 1fr)");
    expect(
      chatGridColumns({ sidebarWidth: 220, sidebarCollapsed: true, paneWidth: 420 }),
    ).toBe("0px 0px minmax(0, 1fr) 5px 420px");
  });
});
