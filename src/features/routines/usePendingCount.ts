import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export function usePendingCount(): number {
  const [count, setCount] = useState(0);

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      try {
        const next = await invoke<number>("routine_pending_count");
        if (!cancelled && typeof next === "number") setCount(next);
      } catch {
        if (!cancelled) setCount(0);
      }
    };
    void load();
    let unlisten: (() => void) | undefined;
    void listen<number>("routine-pending-changed", (event) => {
      if (typeof event.payload === "number") setCount(event.payload);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  return count;
}
