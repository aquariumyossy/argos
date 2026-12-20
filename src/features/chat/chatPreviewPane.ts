/** Chat window width below this keeps a new output file from opening the pane. */
export const CHAT_PREVIEW_NARROW_WIDTH = 1060;

export const PREVIEW_PANE_WIDTH_KEY = "argos.chat.previewPaneWidth";
export const PREVIEW_PANE_MIN = 280;
export const PREVIEW_PANE_DEFAULT = 420;
/** Dragging may widen the pane up to this share of the chat window. */
export const PREVIEW_PANE_MAX_RATIO = 0.75;
/** Keep the conversation column usable while the preview pane is open. */
export const PREVIEW_CHAT_MIN = 280;
export const CHAT_SPLITTER_WIDTH = 5;

export type PreviewPaneLayout = {
  sidebarWidth?: number;
  sidebarCollapsed?: boolean;
};

export type OutputWatch = {
  threadId: string | null;
  primed: boolean;
  names: ReadonlySet<string>;
};

export function outputNameKey(name: string): string {
  return name.trim().toLowerCase();
}

export function emptyOutputWatch(): OutputWatch {
  return { threadId: null, primed: false, names: new Set() };
}

/** Files already on screen when a thread is opened. They do not auto-open the pane. */
export function primeOutputWatch(
  threadId: string | null,
  names: readonly string[],
): OutputWatch {
  const set = new Set<string>();
  for (const name of names) {
    const key = outputNameKey(name);
    if (key) set.add(key);
  }
  return { threadId, primed: threadId != null, names: set };
}

/** Keep the baseline when the same thread reloads. A different thread starts over. */
export function noteOutputBaseline(
  watch: OutputWatch,
  threadId: string | null,
  names: readonly string[],
): OutputWatch {
  if (watch.primed && watch.threadId === threadId) return watch;
  return primeOutputWatch(threadId, names);
}

/**
 * Names that appeared after the baseline, in list order.
 * The returned watch includes them, so the same file is not opened again.
 */
export function takeFreshOutputNames(
  watch: OutputWatch,
  threadId: string | null,
  names: readonly string[],
): { watch: OutputWatch; fresh: string[] } {
  if (!threadId || !watch.primed || watch.threadId !== threadId) {
    return { watch, fresh: [] };
  }
  const fresh: string[] = [];
  let next: Set<string> | null = null;
  for (const name of names) {
    const key = outputNameKey(name);
    if (!key || watch.names.has(key) || next?.has(key)) continue;
    if (!next) next = new Set(watch.names);
    next.add(key);
    fresh.push(name);
  }
  if (!next) return { watch, fresh };
  return { watch: { threadId, primed: true, names: next }, fresh };
}

export function outputFileNames(
  cards: ReadonlyMap<string, readonly { name: string }[]>,
): string[] {
  const names: string[] = [];
  const seen = new Set<string>();
  for (const list of cards.values()) {
    for (const file of list) {
      const key = outputNameKey(file.name);
      if (!key || seen.has(key)) continue;
      seen.add(key);
      names.push(file.name);
    }
  }
  return names;
}

export function findOutputFile<T extends { name: string }>(
  cards: ReadonlyMap<string, readonly T[]>,
  name: string,
): T | null {
  const key = outputNameKey(name);
  if (!key) return null;
  for (const list of cards.values()) {
    for (const file of list) {
      if (outputNameKey(file.name) === key) return file;
    }
  }
  return null;
}

export function shouldAutoOpenPreview(windowWidth: number): boolean {
  return Number.isFinite(windowWidth) && windowWidth >= CHAT_PREVIEW_NARROW_WIDTH;
}

/** A manual open on a narrow chat window hides the conversation list. */
export function sidebarCollapseForOpen(windowWidth: number, manual: boolean): boolean {
  return manual && Number.isFinite(windowWidth) && windowWidth < CHAT_PREVIEW_NARROW_WIDTH;
}

function sidebarOccupied(layout?: PreviewPaneLayout): { width: number; splitter: number } {
  if (!layout || layout.sidebarCollapsed) return { width: 0, splitter: 0 };
  const width = Math.max(0, Math.round(layout.sidebarWidth ?? 0));
  return { width, splitter: width > 0 ? CHAT_SPLITTER_WIDTH : 0 };
}

export function previewPaneMaxWidth(
  containerWidth?: number,
  layout?: PreviewPaneLayout,
): number | null {
  if (!containerWidth || containerWidth <= 0) return null;
  const ratioMax = Math.floor(containerWidth * PREVIEW_PANE_MAX_RATIO);
  if (!layout) {
    return Math.max(PREVIEW_PANE_MIN, ratioMax);
  }
  const side = sidebarOccupied(layout);
  const remaining = containerWidth - side.width - side.splitter - CHAT_SPLITTER_WIDTH;
  const chatSafeMax = remaining - PREVIEW_CHAT_MIN;
  const capped = Math.min(ratioMax, remaining, chatSafeMax);
  if (capped >= PREVIEW_PANE_MIN) return capped;
  return Math.max(0, Math.min(PREVIEW_PANE_MIN, remaining));
}

export function clampPreviewPaneWidth(
  width: number,
  containerWidth?: number,
  layout?: PreviewPaneLayout,
): number {
  const max = previewPaneMaxWidth(containerWidth, layout);
  if (!Number.isFinite(width)) {
    const fallback = PREVIEW_PANE_DEFAULT;
    return max == null ? fallback : Math.min(max, Math.max(PREVIEW_PANE_MIN, fallback));
  }
  const rounded = Math.max(PREVIEW_PANE_MIN, Math.round(width));
  if (max == null) return rounded;
  if (max < PREVIEW_PANE_MIN) return Math.max(0, Math.min(rounded, max));
  return Math.min(max, rounded);
}

export function loadPreviewPaneWidth(
  raw: string | null,
  containerWidth?: number,
  layout?: PreviewPaneLayout,
): number {
  if (!raw) return clampPreviewPaneWidth(PREVIEW_PANE_DEFAULT, containerWidth, layout);
  return clampPreviewPaneWidth(Number(raw), containerWidth, layout);
}

export function chatGridColumns(options: {
  sidebarWidth: number;
  sidebarCollapsed: boolean;
  paneWidth: number | null;
}): string {
  const side = options.sidebarCollapsed
    ? "0px 0px"
    : `${Math.round(options.sidebarWidth)}px 5px`;
  const main = "minmax(0, 1fr)";
  if (options.paneWidth == null) return `${side} ${main}`;
  return `${side} ${main} 5px ${Math.round(options.paneWidth)}px`;
}

export function readChatWindowWidth(root: HTMLElement | null): number {
  const measured = root?.clientWidth ?? 0;
  if (measured > 0) return measured;
  if (typeof window !== "undefined" && window.innerWidth > 0) return window.innerWidth;
  return 0;
}
