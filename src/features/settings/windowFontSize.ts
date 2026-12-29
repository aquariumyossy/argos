import { useEffect, useLayoutEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { SETTINGS_NUMBER_BOUNDS, clampSettingsNumber } from "./settingsNumber";

export const DEFAULT_WINDOW_FONT_SIZE = SETTINGS_NUMBER_BOUNDS.fontSize.fallback;

/** A positive finite number is clamped to the settings range. Anything else is "no value". */
export function readWindowFontSize(value: unknown): number | null {
  if (typeof value !== "number" || !Number.isFinite(value)) return null;
  return clampSettingsNumber(value, SETTINGS_NUMBER_BOUNDS.fontSize);
}

let fontSizeUsers = 0;

/**
 * Font size for a Tauri window. Loads it on open and again when settings are saved.
 * `rem` in that window follows the same number, so text written in rem scales with it.
 * Nested views (for example an embedded preview) share the document size and only
 * clear it when the last user unmounts.
 */
export function useWindowFontSize(): number {
  const [fontSize, setFontSize] = useState(DEFAULT_WINDOW_FONT_SIZE);

  useLayoutEffect(() => {
    fontSizeUsers += 1;
    document.documentElement.style.fontSize = `${fontSize}px`;
    return () => {
      fontSizeUsers = Math.max(0, fontSizeUsers - 1);
      if (fontSizeUsers === 0) {
        document.documentElement.style.fontSize = "";
      }
    };
  }, [fontSize]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    const pull = () => {
      void invoke<{ fontSize?: unknown }>("get_settings")
        .then((settings) => {
          if (cancelled || !settings) return;
          const next = readWindowFontSize(settings.fontSize);
          if (next == null) return;
          setFontSize(next);
        })
        .catch(() => {});
    };
    pull();
    void listen("settings-updated", () => {
      pull();
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  return fontSize;
}
