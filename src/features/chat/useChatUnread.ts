import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type ChatUnreadSnapshot = {
  count: number;
  threadIds: string[];
};

const EMPTY: ChatUnreadSnapshot = { count: 0, threadIds: [] };

function normalize(payload: unknown): ChatUnreadSnapshot {
  if (!payload || typeof payload !== "object") return EMPTY;
  const row = payload as { count?: unknown; threadIds?: unknown };
  const count = typeof row.count === "number" ? row.count : 0;
  const threadIds = Array.isArray(row.threadIds)
    ? row.threadIds.filter((id): id is string => typeof id === "string")
    : [];
  return { count, threadIds };
}

export function useChatUnread(): ChatUnreadSnapshot {
  const [snapshot, setSnapshot] = useState<ChatUnreadSnapshot>(EMPTY);

  useEffect(() => {
    let cancelled = false;
    const load = async () => {
      try {
        const next = await invoke<ChatUnreadSnapshot>("chat_unread_snapshot");
        if (!cancelled) setSnapshot(normalize(next));
      } catch {
        if (!cancelled) setSnapshot(EMPTY);
      }
    };
    void load();
    let unlisten: (() => void) | undefined;
    void listen<ChatUnreadSnapshot>("chat-unread-changed", (event) => {
      setSnapshot(normalize(event.payload));
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  return snapshot;
}