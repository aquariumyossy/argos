const CONTROLS =
  "button, a, input, textarea, select, summary, [role='button'], [role='link'], [role='menuitem'], [role='option'], [role='tab']";

/** True when the key event comes from a control that has its own Enter action. */
export function isInteractiveTarget(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && target.closest(CONTROLS) !== null;
}
