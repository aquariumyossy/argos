/** Cap matches `Math.min(window.innerHeight * 0.35, 240)`. */
export const COMPOSER_MAX_PX = 240;

export type ComposerBox = {
  /** Empty string clears the inline height so the textarea returns to rows. */
  height: string;
  overflowY: "hidden" | "auto";
};

export function composerCapPx(viewportHeight: number): number {
  const view = Number.isFinite(viewportHeight) ? viewportHeight : 0;
  return Math.min(view * 0.35, COMPOSER_MAX_PX);
}

/**
 * Grow with the content, never above the cap, and never below the resting
 * height while there is still text. An empty value drops the inline height.
 */
export function composerBox(input: {
  empty: boolean;
  scrollHeight: number;
  minHeight: number;
  viewportHeight: number;
}): ComposerBox {
  if (input.empty) return { height: "", overflowY: "hidden" };
  const cap = composerCapPx(input.viewportHeight);
  const content = Math.max(0, input.scrollHeight);
  const floor = Math.max(0, input.minHeight);
  const height = Math.min(Math.max(content, floor), cap);
  if (height <= 0) return { height: "", overflowY: "hidden" };
  return {
    height: `${height}px`,
    overflowY: content > height ? "auto" : "hidden",
  };
}

/**
 * Measure the textarea and write its height. Call after the value changes
 * and when the window resizes. Empty text clears the inline height.
 */
export function applyComposerHeight(
  el: HTMLTextAreaElement,
  viewportHeight = window.innerHeight,
): void {
  if (el.value.length === 0) {
    delete el.dataset.composerMinPx;
    el.style.height = "";
    el.style.overflowY = "hidden";
    return;
  }
  let min = Number(el.dataset.composerMinPx ?? "");
  if (!Number.isFinite(min) || min <= 0) {
    const prev = el.style.height;
    el.style.height = "";
    min = el.getBoundingClientRect().height || el.offsetHeight;
    el.style.height = prev;
    if (min > 0) el.dataset.composerMinPx = String(min);
  }
  const prev = el.style.height;
  el.style.height = "auto";
  const scrollHeight = el.scrollHeight;
  el.style.height = prev;
  const box = composerBox({
    empty: false,
    scrollHeight,
    minHeight: min > 0 ? min : 0,
    viewportHeight,
  });
  el.style.height = box.height;
  el.style.overflowY = box.overflowY;
}
