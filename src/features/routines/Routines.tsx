import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { useWindowFontSize } from "../settings/windowFontSize";
import { chatUnreadAriaLabel, chatUnreadBadgeLabel } from "../chat/chatUnreadBadge";
import ChatDestPicker, { attachToChat } from "../chat/ChatDestPicker";
import NoteDestPicker, { keepToNote } from "../notes/NoteDestPicker";
import { noteIdFromArgosHref } from "../chat/assistantMd";
import { useChatUnread } from "../chat/useChatUnread";
import { pendingAriaLabel, pendingBadgeLabel } from "./pendingBadge";
import { RoutineResultBody } from "./RoutineResultBody";
import { usePendingCount } from "./usePendingCount";
import { useConfirm } from "../../components/ConfirmDialog";
import OcrProgressHint from "../ocr/OcrProgressHint";
import { decideAppKey, modalBlocksAppKeys } from "../../appKeys";
import { commitRoutineIntervalMinutes } from "./routineInterval";
import {
  buildRoutineScopeOptions,
  type RoutineScopeOption,
  type SearchScopesResult,
} from "./routineScopes";
import "./routines.css";

type ScheduleKind = "daily" | "weekly" | "interval" | "once";

type RoutineRow = {
  id: string;
  name: string;
  prompt: string;
  enabled: boolean;
  scheduleKind: string;
  scheduleJson: string;
  pathPrefix: string;
  pendingMode: string;
  nextRunAt: number;
  lastRunAt: number;
  chatThreadId?: string;
};

type RoutineProgress = {
  routineId: string;
  step: string;
};

type PendingRunSummary = {
  routineId: string;
};

type RoutineRunRow = {
  id: string;
  routineId: string;
  startedAt: number;
  finishedAt: number;
  status: string;
  result: string;
  error: string;
  pending: boolean;
  readAt: number;
  trigger: string;
};

type FolderRow = { id: number; path: string; enabled: boolean };

type Draft = {
  name: string;
  prompt: string;
  kind: ScheduleKind;
  time: string;
  weekdays: number[];
  minutes: number;
  onceDate: string;
  onceTime: string;
  pathPrefix: string;
  pendingMode: "always" | "on_findings";
  enabled: boolean;
};

const WEEKDAYS = [
  { id: 1, label: "月" },
  { id: 2, label: "火" },
  { id: 3, label: "水" },
  { id: 4, label: "木" },
  { id: 5, label: "金" },
  { id: 6, label: "土" },
  { id: 7, label: "日" },
];

function emptyDraft(): Draft {
  return {
    name: "",
    prompt: "",
    kind: "daily",
    time: "08:00",
    weekdays: [1, 2, 3, 4, 5],
    minutes: 30,
    onceDate: "",
    onceTime: "08:00",
    pathPrefix: "",
    pendingMode: "always",
    enabled: true,
  };
}

function parseSchedule(row: RoutineRow): Draft {
  const draft = emptyDraft();
  draft.name = row.name;
  draft.prompt = row.prompt;
  draft.pathPrefix = row.pathPrefix;
  draft.pendingMode = row.pendingMode === "on_findings" ? "on_findings" : "always";
  draft.enabled = row.enabled;
  try {
    const parsed = JSON.parse(row.scheduleJson) as {
      kind?: string;
      time?: string;
      weekdays?: number[];
      minutes?: number;
      at?: string;
    };
    const kind = (parsed.kind || row.scheduleKind) as ScheduleKind;
    draft.kind = kind;
    if (parsed.time) draft.time = parsed.time;
    if (parsed.weekdays) draft.weekdays = parsed.weekdays;
    if (parsed.minutes) draft.minutes = parsed.minutes;
    if (parsed.at) {
      const [date, time] = parsed.at.replace(" ", "T").split("T");
      draft.onceDate = date ?? "";
      draft.onceTime = (time ?? "08:00").slice(0, 5);
    }
  } catch {
    draft.kind = (row.scheduleKind as ScheduleKind) || "daily";
  }
  return draft;
}

function schedulePayload(draft: Draft) {
  if (draft.kind === "weekly") {
    return { kind: "weekly", time: draft.time, weekdays: draft.weekdays };
  }
  if (draft.kind === "interval") {
    return { kind: "interval", minutes: draft.minutes };
  }
  if (draft.kind === "once") {
    return { kind: "once", at: `${draft.onceDate}T${draft.onceTime}` };
  }
  return { kind: "daily", time: draft.time };
}

function describeSchedule(row: RoutineRow): string {
  try {
    const parsed = JSON.parse(row.scheduleJson) as {
      kind?: string;
      time?: string;
      weekdays?: number[];
      minutes?: number;
      at?: string;
    };
    if (parsed.kind === "weekly") {
      const names = (parsed.weekdays ?? [])
        .map((d) => WEEKDAYS.find((w) => w.id === d)?.label ?? "")
        .filter(Boolean)
        .join("・");
      return `毎週${names} ${parsed.time ?? ""}`;
    }
    if (parsed.kind === "interval") return `${parsed.minutes ?? "?"}分ごと`;
    if (parsed.kind === "once") return `一度だけ ${(parsed.at ?? "").replace("T", " ")}`;
    return `毎日 ${parsed.time ?? ""}`;
  } catch {
    return row.scheduleKind;
  }
}

function latestUnreadOrLatest(runs: RoutineRunRow[]): RoutineRunRow | null {
  const unread = runs.find((run) => run.pending);
  if (unread) return unread;
  const completed = runs.find((run) => run.status !== "running");
  return completed ?? runs[0] ?? null;
}

async function isRoutinesWindowVisible(): Promise<boolean> {
  try {
    const win = getCurrentWindow();
    if (typeof win.isVisible === "function") {
      const visible = await win.isVisible();
      if (!visible) return false;
    }
  } catch {
    /* jsdom and missing window APIs fall back to document visibility */
  }
  return typeof document === "undefined" || document.visibilityState !== "hidden";
}

function pendingCountsByRoutine(rows: PendingRunSummary[]): Record<string, number> {
  const counts: Record<string, number> = {};
  for (const row of rows) {
    const id = (row.routineId ?? "").trim();
    if (!id) continue;
    counts[id] = (counts[id] ?? 0) + 1;
  }
  return counts;
}

function formatUnix(ts: number): string {
  if (!ts) return "—";
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function NavIcon({ children }: { children: ReactNode }) {
  return (
    <svg
      viewBox="0 0 16 16"
      width="16"
      height="16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

function IconSearch() {
  return (
    <NavIcon>
      <circle cx="7" cy="7" r="4" />
      <path d="m13 13-2.5-2.5" />
    </NavIcon>
  );
}

function IconChat() {
  return (
    <NavIcon>
      <path d="M3.25 3.5h9.5A1.25 1.25 0 0 1 14 4.75v5.25A1.25 1.25 0 0 1 12.75 11.25H8.1L4.75 13.5v-2.25H3.25A1.25 1.25 0 0 1 2 10V4.75A1.25 1.25 0 0 1 3.25 3.5Z" />
    </NavIcon>
  );
}

function IconNotes() {
  return (
    <NavIcon>
      <path d="M3.5 3.25h9A1.25 1.25 0 0 1 13.75 4.5v7A1.25 1.25 0 0 1 12.5 12.75h-9A1.25 1.25 0 0 1 2.25 11.5v-7A1.25 1.25 0 0 1 3.5 3.25Z" />
      <path d="M5.25 6.25h5.5" />
      <path d="M5.25 8.75h4" />
    </NavIcon>
  );
}

function IconSettings() {
  return (
    <svg
      viewBox="0 0 24 24"
      width="16"
      height="16"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z" />
    </svg>
  );
}

export default function Routines() {
  const fontSize = useWindowFontSize();
  const pendingCount = usePendingCount();
  const chatUnreadCount = useChatUnread().count;
  const chatUnreadBadge = chatUnreadBadgeLabel(chatUnreadCount);
  const [routines, setRoutines] = useState<RoutineRow[]>([]);
  const [folders, setFolders] = useState<FolderRow[]>([]);
  const foldersRef = useRef<FolderRow[]>([]);
  foldersRef.current = folders;
  const [listReady, setListReady] = useState(false);
  const [scopeReloadKey, setScopeReloadKey] = useState(0);
  const [scopeOptions, setScopeOptions] = useState<RoutineScopeOption[]>([]);
  const [minutesText, setMinutesText] = useState("30");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [runs, setRuns] = useState<RoutineRunRow[]>([]);
  const [openRun, setOpenRun] = useState<RoutineRunRow | null>(null);
  const [draft, setDraft] = useState<Draft>(emptyDraft);
  const [editing, setEditing] = useState(false);
  const creatingRef = useRef(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [runningId, setRunningId] = useState<string | null>(null);
  const [runningStep, setRunningStep] = useState("");
  const [pendingByRoutine, setPendingByRoutine] = useState<Record<string, number>>({});
  const [promptExpanded, setPromptExpanded] = useState(false);
  const [promptOverflow, setPromptOverflow] = useState(false);
  const [copied, setCopied] = useState(false);
  const [resultNotice, setResultNotice] = useState("");
  const { confirm, confirmDialog } = useConfirm();
  const copyTimer = useRef<number | null>(null);
  const promptRef = useRef<HTMLParagraphElement | null>(null);
  const skipAutoOpenRef = useRef(false);
  const autoOpenSeq = useRef(0);
  const selectedIdRef = useRef<string | null>(null);
  selectedIdRef.current = selectedId;
  const openRunRef = useRef<RoutineRunRow | null>(null);
  openRunRef.current = openRun;
  const [windowVisible, setWindowVisible] = useState(false);
  const windowVisibleRef = useRef(false);
  windowVisibleRef.current = windowVisible;
  const [focusReady, setFocusReady] = useState(false);
  const focusReadyRef = useRef(false);
  const [selectionEpoch, setSelectionEpoch] = useState(0);
  const applyFocusInFlightRef = useRef(0);
  const editingRef = useRef(false);
  editingRef.current = editing;

  const setCreatingMode = (value: boolean) => {
    creatingRef.current = value;
  };

  const selected = useMemo(
    () => routines.find((row) => row.id === selectedId) ?? null,
    [routines, selectedId],
  );

  const loadPendingByRoutine = useCallback(async () => {
    try {
      const rows = await invoke<PendingRunSummary[]>("routine_pending_runs");
      setPendingByRoutine(Array.isArray(rows) ? pendingCountsByRoutine(rows) : {});
    } catch {
      setPendingByRoutine({});
    }
  }, []);

  const loadProgress = useCallback(async () => {
    try {
      const progress = await invoke<RoutineProgress | null>("routine_running_progress");
      setRunningStep(progress?.step?.trim() ?? "");
    } catch {
      setRunningStep("");
    }
  }, []);

  const load = useCallback(async () => {
    const [list, folderRows, running] = await Promise.all([
      invoke<RoutineRow[]>("routine_list"),
      invoke<FolderRow[]>("list_folders"),
      invoke<string | null>("routine_running_id"),
    ]);
    setRoutines(list);
    setFolders(folderRows.filter((folder) => folder.enabled));
    setRunningId(running);
    if (!running) setRunningStep("");
    await Promise.all([loadPendingByRoutine(), running ? loadProgress() : Promise.resolve()]);
    setSelectedId((current) => {
      if (creatingRef.current) return null;
      if (current && list.some((row) => row.id === current)) return current;
      return list[0]?.id ?? null;
    });
    setListReady(true);
  }, [loadPendingByRoutine, loadProgress]);

  const loadRuns = useCallback(async (routineId: string | null) => {
    if (!routineId) {
      setRuns([]);
      return [];
    }
    try {
      const rows = await invoke<RoutineRunRow[]>("routine_list_runs", { routineId });
      const list = Array.isArray(rows) ? rows : [];
      if (selectedIdRef.current && selectedIdRef.current !== routineId) return list;
      setRuns(list);
      return list;
    } catch (err) {
      if (!selectedIdRef.current || selectedIdRef.current === routineId) {
        setRuns([]);
        setOpenRun(null);
      }
      throw err;
    }
  }, []);

  useEffect(() => {
    void load().catch((err) => setError(String(err)));
  }, [load]);

  useEffect(() => {
    setPromptExpanded(false);
    setResultNotice("");
    setOpenRun((current) => (current && current.routineId === selectedId ? current : null));
  }, [selectedId]);

  const openLatestForSelection = useCallback(
    async (routineId: string | null, force = false) => {
      if (applyFocusInFlightRef.current > 0) return;
      if (!routineId || editingRef.current || creatingRef.current) return;
      if (!focusReadyRef.current) return;
      const seq = ++autoOpenSeq.current;
      if (!force && openRunRef.current) {
        await loadRuns(routineId);
        if (seq !== autoOpenSeq.current) return;
        return;
      }
      const visible = await isRoutinesWindowVisible();
      if (seq !== autoOpenSeq.current) return;
      if (applyFocusInFlightRef.current > 0) return;
      if (!visible) {
        await loadRuns(routineId);
        if (seq !== autoOpenSeq.current) return;
        return;
      }
      try {
        const rows = await loadRuns(routineId);
        if (seq !== autoOpenSeq.current) return;
        if (applyFocusInFlightRef.current > 0) return;
        const target = latestUnreadOrLatest(rows);
        if (!target) {
          setOpenRun(null);
          return;
        }
        const opened = await invoke<RoutineRunRow>("routine_open_run", { id: target.id });
        if (seq !== autoOpenSeq.current) return;
        if (applyFocusInFlightRef.current > 0) return;
        setOpenRun(opened);
        await loadRuns(routineId);
        if (seq !== autoOpenSeq.current) return;
        await loadPendingByRoutine();
      } catch (err) {
        if (seq === autoOpenSeq.current) setError(String(err));
      }
    },
    [loadPendingByRoutine, loadRuns],
  );

  useEffect(() => {
    let cancelled = false;
    const syncVisible = async () => {
      const visible = await isRoutinesWindowVisible();
      if (!cancelled) setWindowVisible(visible);
    };
    void syncVisible();
    const onVisibility = () => {
      void syncVisible();
    };
    document.addEventListener("visibilitychange", onVisibility);
    let unlistenFocus: (() => void) | undefined;
    try {
      void getCurrentWindow()
        .onFocusChanged((event) => {
          if (event.payload) {
            setWindowVisible(true);
            setScopeReloadKey((key) => key + 1);
          } else {
            void syncVisible();
          }
        })
        .then((fn) => {
          if (cancelled) fn();
          else unlistenFocus = fn;
        });
    } catch {
      /* tests may omit the window API */
    }
    return () => {
      cancelled = true;
      document.removeEventListener("visibilitychange", onVisibility);
      unlistenFocus?.();
    };
  }, [openLatestForSelection]);

  useEffect(() => {
    if (!focusReady) return;
    if (!selectedId || creatingRef.current) {
      if (!selectedId) {
        setRuns([]);
        setOpenRun(null);
      }
      return;
    }
    if (editingRef.current) {
      void loadRuns(selectedId).catch((err) => setError(String(err)));
      return;
    }
    if (!windowVisible) {
      void loadRuns(selectedId).catch((err) => setError(String(err)));
      return;
    }
    if (applyFocusInFlightRef.current > 0) {
      void loadRuns(selectedId).catch((err) => setError(String(err)));
      return;
    }
    if (skipAutoOpenRef.current) {
      skipAutoOpenRef.current = false;
      void loadRuns(selectedId).catch((err) => setError(String(err)));
      return;
    }
    if (openRunRef.current) {
      void loadRuns(selectedId).catch((err) => setError(String(err)));
      return;
    }
    void openLatestForSelection(selectedId);
  }, [focusReady, loadRuns, openLatestForSelection, selectedId, selectionEpoch, windowVisible]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen("routines-updated", () => {
      if (cancelled) return;
      void load();
      void (async () => {
        const rows = await loadRuns(selectedIdRef.current);
        if (cancelled) return;
        const current = openRunRef.current;
        if (!current) return;
        if (current.routineId !== selectedIdRef.current) {
          setOpenRun(null);
          return;
        }
        const fresh = rows.find((row) => row.id === current.id);
        if (!fresh) return;
        if (windowVisibleRef.current && fresh.pending && !editingRef.current) {
          try {
            const opened = await invoke<RoutineRunRow>("routine_open_run", { id: fresh.id });
            if (cancelled) return;
            if (opened.routineId !== selectedIdRef.current) return;
            setOpenRun(opened);
            await loadRuns(selectedIdRef.current);
            await loadPendingByRoutine();
            return;
          } catch (err) {
            setError(String(err));
          }
        }
        setOpenRun(fresh);
      })().catch((err) => setError(String(err)));
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [load, loadPendingByRoutine, loadRuns]);

  const applyFocus = useCallback(async () => {
    applyFocusInFlightRef.current += 1;
    autoOpenSeq.current += 1;
    try {
      const focus = await invoke<{ routineId: string; runId: string } | null>(
        "routine_take_focus",
      );
      if (!focus?.routineId || !focus.runId) return;
      skipAutoOpenRef.current = true;
      setCreatingMode(false);
      setEditing(false);
      setSelectedId(focus.routineId);
      setSelectionEpoch((value) => value + 1);
      const opened = await invoke<RoutineRunRow>("routine_open_run", { id: focus.runId });
      if (opened.routineId !== focus.routineId) return;
      setOpenRun(opened);
      await loadRuns(focus.routineId);
      await loadPendingByRoutine();
    } catch (err) {
      setError(String(err));
    } finally {
      applyFocusInFlightRef.current = Math.max(0, applyFocusInFlightRef.current - 1);
      focusReadyRef.current = true;
      setFocusReady(true);
      if (applyFocusInFlightRef.current === 0) {
        setSelectionEpoch((value) => value + 1);
      }
    }
  }, [loadPendingByRoutine, loadRuns]);

  useEffect(() => {
    void applyFocus();
  }, [applyFocus]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen("routines-focus", () => {
      if (cancelled) return;
      void applyFocus();
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [applyFocus]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<RoutineProgress>("routine-progress", (event) => {
      if (cancelled) return;
      const routineId = event.payload?.routineId?.trim() ?? "";
      if (routineId) setRunningId(routineId);
      const step = event.payload?.step?.trim() ?? "";
      if (step) setRunningStep(step);
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  async function saveDraft() {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      const minutes =
        draft.kind === "interval"
          ? commitRoutineIntervalMinutes(minutesText, draft.minutes)
          : draft.minutes;
      const committed = draft.kind === "interval" ? { ...draft, minutes } : draft;
      if (draft.kind === "interval") {
        setDraft(committed);
        setMinutesText(String(minutes));
      }
      const input = {
        name: committed.name,
        prompt: committed.prompt,
        schedule: schedulePayload(committed),
        pathPrefix: committed.pathPrefix,
        pendingMode: committed.pendingMode,
        enabled: committed.enabled,
      };
      if (editing && selectedId) {
        await invoke("routine_update", { id: selectedId, input });
      } else {
        const created = await invoke<RoutineRow>("routine_create", { input });
        setCreatingMode(false);
        setSelectedId(created.id);
      }
      setEditing(false);
      await load();
    } catch (err) {
      setError(String(err));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function toggleEnabled(row: RoutineRow) {
    setError("");
    try {
      await invoke("routine_set_enabled", { id: row.id, enabled: !row.enabled });
      await load();
    } catch (err) {
      setError(String(err));
    }
  }

  async function removeRoutine(row: RoutineRow) {
    const ok = await confirm({
      title: "行動予定を削除",
      target: row.name,
      message: "この行動予定と、すべての実行履歴を削除します。\n原本ファイルは変わりません。",
      confirmLabel: "削除",
      destructive: true,
    });
    if (!ok) return;
    setError("");
    try {
      await invoke("routine_delete", { id: row.id });
      setOpenRun(null);
      if (routines.every((item) => item.id === row.id)) {
        setDraft(emptyDraft());
        setMinutesText(String(emptyDraft().minutes));
        setEditing(false);
        setCreatingMode(false);
      }
      await load();
    } catch (err) {
      setError(String(err));
    }
  }

  async function runNow(row: RoutineRow) {
    setError("");
    try {
      await invoke("routine_run_now", { id: row.id });
      await load();
    } catch (err) {
      setError(String(err));
    }
  }

  async function stopRunning() {
    setError("");
    try {
      await invoke("routine_cancel_running");
      await load();
      await loadRuns(selectedId);
    } catch (err) {
      setError(String(err));
    }
  }

  async function openResult(run: RoutineRunRow) {
    setError("");
    try {
      const opened = await invoke<RoutineRunRow>("routine_open_run", { id: run.id });
      setOpenRun(opened);
      await loadRuns(selectedId);
      await loadPendingByRoutine();
    } catch (err) {
      setError(String(err));
    }
  }

  useEffect(() => {
    setCopied(false);
    setResultNotice("");
  }, [openRun?.id]);

  useEffect(() => {
    return () => {
      if (copyTimer.current) window.clearTimeout(copyTimer.current);
    };
  }, []);

  const copyText = openRun
    ? openRun.status === "error"
      ? openRun.error || openRun.result
      : openRun.result || openRun.error
    : "";

  async function copyOpenRun() {
    if (!copyText) return;
    try {
      await writeText(copyText);
      setCopied(true);
      if (copyTimer.current) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(false), 1600);
    } catch (err) {
      setError(String(err));
    }
  }

  async function openNote(noteId: string) {
    const id = noteIdFromArgosHref(`argos://note/${noteId}`);
    if (!id) return;
    try {
      await invoke("set_active_note", { id });
      await invoke("show_notes_window");
    } catch (err) {
      setError(String(err));
    }
  }

  async function sendOpenRunToNote(noteId: "new" | string) {
    if (!selected || !openRun || !copyText) return;
    if (openRun.routineId !== selected.id) return;
    setError("");
    try {
      const result = await keepToNote(
        {
          query: "",
          body: copyText,
          snippet: copyText,
          path: `routine:${selected.id}:${openRun.id}`,
          title: selected.name,
          source: "routine",
          docKind: "routine",
          paragraphId: openRun.id,
          label: "行動予定の結果",
        },
        noteId,
      );
      const dest = result.note?.title?.trim() || "無題のノート";
      setResultNotice(
        result.created
          ? result.createdNote
            ? "新しいノートにキープした"
            : `『${dest}』にキープした`
          : `『${dest}』にすでにキープ済み`,
      );
    } catch (err) {
      setError(String(err));
    }
  }

  async function sendOpenRunToChat(threadId: "new" | string) {
    if (!selected || !openRun || !copyText) return;
    if (openRun.routineId !== selected.id) return;
    setError("");
    try {
      const result = await attachToChat(
        [
          {
            path: `routine:${selected.id}:${openRun.id}`,
            title: selected.name,
            paragraphId: openRun.id,
            body: copyText,
            query: "",
            origin: "attach",
          },
        ],
        selected.name,
        threadId,
      );
      const dest = result.thread?.title?.trim() || "新しい会話";
      if (result.added > 0) {
        setResultNotice(
          result.createdThread ? "新しいチャットに送った" : `『${dest}』に追加した`,
        );
      } else if (result.skipped > 0) {
        setResultNotice("同じ出典がすでに読込前にあります");
      } else {
        setResultNotice("本文が空のため送れませんでした");
      }
    } catch (err) {
      setError(String(err));
    }
  }

  async function openOriginChat(threadId: string) {
    const id = threadId.trim();
    if (!id) return;
    setError("");
    try {
      await invoke("llm_set_active_thread", { id });
      await invoke("show_chat_window");
    } catch (err) {
      setError(String(err));
    }
  }

  useLayoutEffect(() => {
    const el = promptRef.current;
    const measure = () => {
      if (!el || promptExpanded) {
        setPromptOverflow(false);
        return;
      }
      setPromptOverflow(el.scrollHeight > el.clientHeight + 1);
    };
    measure();
    if (!el || promptExpanded) return;
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", measure);
      return () => window.removeEventListener("resize", measure);
    }
    const observer = new ResizeObserver(() => measure());
    observer.observe(el);
    return () => observer.disconnect();
  }, [editing, fontSize, promptExpanded, selected?.prompt, selectedId]);

  const badge = pendingBadgeLabel(pendingCount);
  const formOpen = editing || creatingRef.current || !selected;
  const scopeFormOpen = listReady && formOpen;
  const draftPathRef = useRef(draft.pathPrefix);
  draftPathRef.current = draft.pathPrefix;
  useEffect(() => {
    if (!scopeFormOpen) return;
    let cancelled = false;
    void (async () => {
      let scopes: SearchScopesResult["scopes"] = [];
      let recent: SearchScopesResult["recent"] = [];
      try {
        const result = await invoke<SearchScopesResult | null>("list_search_scopes", { query: null });
        scopes = result?.scopes ?? [];
        recent = result?.recent ?? [];
      } catch {
        scopes = [];
        recent = [];
      }
      let mailNames: string[] = [];
      try {
        mailNames = (await invoke<string[] | null>("mail_list_selected_folder_names")) ?? [];
      } catch {
        mailNames = [];
      }
      if (cancelled) return;
      setScopeOptions(
        buildRoutineScopeOptions({
          scopes,
          recent,
          mailNames,
          folders: foldersRef.current,
          savedPath: draftPathRef.current,
        }),
      );
    })();
    return () => {
      cancelled = true;
    };
  }, [scopeFormOpen, scopeReloadKey]);
  const routineDirty =
    formOpen &&
    (editing && selected
      ? JSON.stringify(draft) !== JSON.stringify(parseSchedule(selected))
      : JSON.stringify(draft) !== JSON.stringify(emptyDraft())) ||
    (formOpen && draft.kind === "interval" && minutesText !== String(draft.minutes));

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (modalBlocksAppKeys()) return;
      if (decideAppKey(e) !== "save") return;
      e.preventDefault();
      if (e.repeat) return;
      if (!formOpen || busyRef.current) return;
      void saveDraft();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [formOpen, draft, editing, selectedId, minutesText]);

  return (
    <div className="routines" style={{ fontSize: `${fontSize}px` }}>
      <aside className="routines-sidebar">
        <header className="routines-sidebar-head">
          <h1>
            行動予定
            {badge ? (
              <span className="routines-badge" aria-label={pendingAriaLabel(pendingCount)}>
                {badge}
              </span>
            ) : null}
          </h1>
          <button
            type="button"
            className="routines-btn primary btn btn-primary"
            onClick={() => {
              const next = emptyDraft();
              setDraft(next);
              setMinutesText(String(next.minutes));
              setEditing(false);
              setCreatingMode(true);
              setSelectedId(null);
              setOpenRun(null);
              setScopeReloadKey((key) => key + 1);
            }}
          >
            新規
          </button>
        </header>
        <ul className="routines-list">
          {routines.length === 0 ? (
            <li className="routines-empty">行動予定はまだありません。</li>
          ) : (
            routines.map((row) => (
              <li key={row.id}>
                <button
                  type="button"
                  className={`${row.id === selectedId ? "routines-item active" : "routines-item"} btn btn-text`}
                  onClick={() => {
                    setCreatingMode(false);
                    setEditing(false);
                    const next = parseSchedule(row);
                    setDraft(next);
                    setMinutesText(String(next.minutes));
                    if (row.id === selectedId) {
                      skipAutoOpenRef.current = false;
                      void openLatestForSelection(row.id, true);
                      return;
                    }
                    autoOpenSeq.current += 1;
                    setOpenRun(null);
                    setRuns([]);
                    setSelectedId(row.id);
                  }}
                >
                  <span className="routines-item-name">
                    {row.name}
                    {pendingByRoutine[row.id] ? (
                      <span
                        className="routines-badge"
                        aria-label={`未読 ${pendingBadgeLabel(pendingByRoutine[row.id])}`}
                      >
                        {pendingBadgeLabel(pendingByRoutine[row.id])}
                      </span>
                    ) : null}
                  </span>
                  <span className="routines-item-meta">
                    {describeSchedule(row)} ・ {row.enabled ? "オン" : "オフ"}
                  </span>
                </button>
              </li>
            ))
          )}
        </ul>
        <OcrProgressHint />
        <footer className="routines-sidebar-foot">
          <button
            type="button"
            className="routines-nav-link btn btn-text"
            title="検索"
            aria-label="検索"
            onClick={() => void invoke("show_popup_window")}
          >
            <IconSearch />
          </button>
          <button
            type="button"
            className="routines-nav-link chat-nav-link btn btn-text"
            title="チャット"
            aria-label={chatUnreadAriaLabel(chatUnreadCount)}
            onClick={() => void invoke("show_chat_window")}
          >
            <IconChat />
            {chatUnreadBadge ? <span className="nav-pending-badge">{chatUnreadBadge}</span> : null}
          </button>
          <button
            type="button"
            className="routines-nav-link btn btn-text"
            title="ノート"
            aria-label="ノート"
            onClick={() => void invoke("show_notes_window")}
          >
            <IconNotes />
          </button>
          <button
            type="button"
            className="routines-nav-link btn btn-text"
            title="設定"
            aria-label="設定"
            onClick={() => void invoke("show_settings_window")}
          >
            <IconSettings />
          </button>
        </footer>
      </aside>

      <main className="routines-main">
        {error ? <p className="routines-error">{error}</p> : null}
        {runningId ? (
          <p className="routines-running" role="status">
            実行中
            {routines.find((row) => row.id === runningId)?.name
              ? `（${routines.find((row) => row.id === runningId)?.name}）`
              : ""}
            : {runningStep || "処理しています"}
          </p>
        ) : null}
        {selected && !editing && selectedId ? (
          <>
            <header className="routines-main-head">
              <div className="routines-main-head-text">
                <h2>{selected.name}</h2>
                <p className="routines-muted">
                  {describeSchedule(selected)} ・ {selected.enabled ? "オン" : "オフ"} ・{" "}
                  {selected.pendingMode === "on_findings"
                    ? "変化・該当があるときだけ確認待ちにする"
                    : "毎回確認待ちにする"}
                </p>
              </div>
              <div className="routines-actions">
                <button type="button" className="routines-btn btn btn-secondary" onClick={() => void toggleEnabled(selected)}>
                  {selected.enabled ? "オフにする" : "オンにする"}
                </button>
                <button type="button" className="routines-btn btn btn-secondary" onClick={() => void runNow(selected)}>
                  今すぐ実行
                </button>
                {runningId ? (
                  <button type="button" className="routines-btn btn btn-secondary" onClick={() => void stopRunning()}>
                    停止
                  </button>
                ) : null}
                {selected.chatThreadId?.trim() ? (
                  <button
                    type="button"
                    className="routines-btn btn btn-secondary"
                    onClick={() => void openOriginChat(selected.chatThreadId ?? "")}
                  >
                    元のチャットを開く
                  </button>
                ) : null}
                <button
                  type="button"
                  className="routines-btn btn btn-secondary"
                  onClick={() => {
                    const next = parseSchedule(selected);
                    setDraft(next);
                    setMinutesText(String(next.minutes));
                    setEditing(true);
                  }}
                >
                  編集
                </button>
                <button
                  type="button"
                  className="routines-btn danger btn btn-danger"
                  onClick={() => void removeRoutine(selected)}
                >
                  削除
                </button>
              </div>
            </header>
            <section className="routines-prompt">
              <h3>指示</h3>
              <p
                ref={promptRef}
                className={promptExpanded ? "routines-prompt-text" : "routines-prompt-text is-clamped"}
              >
                {selected.prompt}
              </p>
              {promptOverflow || promptExpanded ? (
                <button
                  type="button"
                  className="routines-prompt-toggle btn btn-secondary"
                  onClick={() => setPromptExpanded((open) => !open)}
                >
                  {promptExpanded ? "折りたたむ" : "全文を表示"}
                </button>
              ) : null}
              {selected.pathPrefix ? (
                <p className="routines-muted">検索範囲: {selected.pathPrefix.replace(/\n/g, "、")}</p>
              ) : (
                <p className="routines-muted">検索範囲: 指定なし（横断）</p>
              )}
            </section>
            <section>
              <h3>実行履歴</h3>
              {runs.length === 0 ? (
                <p className="routines-muted">まだ実行していません。</p>
              ) : (
                <ul className="routines-runs">
                  {runs.map((run) => (
                    <li key={run.id}>
                      <button type="button" className="btn btn-secondary" onClick={() => void openResult(run)}>
                        <span>
                          {formatUnix(run.startedAt)} ・ {run.trigger === "manual" ? "手動" : "予定"} ・{" "}
                          {run.status === "ok" ? "完了" : run.status === "running" ? "実行中" : "失敗"}
                        </span>
                        {run.pending ? <span className="routines-badge">未読</span> : null}
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </section>
            {openRun ? (
              <section className="routines-result">
                <div className="routines-result-head">
                  <h3>結果</h3>
                  <div className="routines-result-tools">
                    {copied ? (
                      <span className="routines-muted" role="status">
                        コピーしました
                      </span>
                    ) : null}
                    {resultNotice ? (
                      <span className="routines-muted" role="status">
                        {resultNotice}
                      </span>
                    ) : null}
                    <button
                      type="button"
                      className="routines-btn btn btn-secondary"
                      disabled={!copyText}
                      onClick={() => void copyOpenRun()}
                    >
                      コピー
                    </button>
                    <NoteDestPicker
                      buttonClassName="routines-btn"
                      title="ノートへ"
                      ariaLabel="ノートへ"
                      disabled={!copyText}
                      onPick={(id) => void sendOpenRunToNote(id)}
                    >
                      ノートへ
                    </NoteDestPicker>
                    <ChatDestPicker
                      buttonClassName="routines-btn"
                      title="チャットへ"
                      ariaLabel="チャットへ"
                      disabled={!copyText}
                      onPick={(id) => void sendOpenRunToChat(id)}
                    >
                      チャットへ
                    </ChatDestPicker>
                  </div>
                </div>
                {openRun.status === "error" && (openRun.error || openRun.result) ? (
                  <pre className="routines-result-error">{openRun.error || openRun.result}</pre>
                ) : openRun.result ? (
                  <RoutineResultBody
                    key={openRun.id}
                    text={openRun.result}
                    onOpenNote={(id) => void openNote(id)}
                  />
                ) : openRun.error ? (
                  <pre className="routines-result-error">{openRun.error}</pre>
                ) : (
                  <p className="routines-muted">（本文なし）</p>
                )}
              </section>
            ) : null}
          </>
        ) : (
          <form
            className="routines-form"
            noValidate
            onSubmit={(event) => {
              event.preventDefault();
              void saveDraft();
            }}
          >
            <h2>{editing ? "行動予定を編集" : "行動予定を作成"}</h2>
            <p className="routines-muted">
              使える道具は、読み取り専用の検索とファイル閲覧、ノートへの書き込みです。原本ファイルは変更しません。
            </p>
            <label>
              名前
              <input
                value={draft.name}
                onChange={(e) => setDraft({ ...draft, name: e.target.value })}
                placeholder="毎朝のメール確認"
              />
            </label>
            <label>
              指示
              <textarea
                value={draft.prompt}
                onChange={(e) => setDraft({ ...draft, prompt: e.target.value })}
                rows={5}
                placeholder="新着メールをまとめて"
              />
            </label>
            <fieldset>
              <legend>予定</legend>
              <label>
                種類
                <select
                  value={draft.kind}
                  onChange={(e) => setDraft({ ...draft, kind: e.target.value as ScheduleKind })}
                >
                  <option value="daily">毎日</option>
                  <option value="weekly">毎週</option>
                  <option value="interval">一定間隔</option>
                  <option value="once">一度だけ</option>
                </select>
              </label>
              {draft.kind === "daily" || draft.kind === "weekly" ? (
                <label>
                  時刻
                  <input
                    type="time"
                    value={draft.time}
                    onChange={(e) => setDraft({ ...draft, time: e.target.value })}
                  />
                </label>
              ) : null}
              {draft.kind === "weekly" ? (
                <div className="routines-weekdays">
                  {WEEKDAYS.map((day) => (
                    <label key={day.id}>
                      <input
                        type="checkbox"
                        checked={draft.weekdays.includes(day.id)}
                        onChange={(e) => {
                          const weekdays = e.target.checked
                            ? [...draft.weekdays, day.id]
                            : draft.weekdays.filter((id) => id !== day.id);
                          setDraft({ ...draft, weekdays });
                        }}
                      />
                      {day.label}
                    </label>
                  ))}
                </div>
              ) : null}
              {draft.kind === "interval" ? (
                <label>
                  間隔（分）
                  <input
                    type="number"
                    step="any"
                    value={minutesText}
                    onChange={(e) => setMinutesText(e.target.value)}
                    onBlur={() => {
                      const minutes = commitRoutineIntervalMinutes(minutesText, draft.minutes);
                      setMinutesText(String(minutes));
                      setDraft({ ...draft, minutes });
                    }}
                  />
                </label>
              ) : null}
              {draft.kind === "once" ? (
                <>
                  <label>
                    日付
                    <input
                      type="date"
                      value={draft.onceDate}
                      onChange={(e) => setDraft({ ...draft, onceDate: e.target.value })}
                    />
                  </label>
                  <label>
                    時刻
                    <input
                      type="time"
                      value={draft.onceTime}
                      onChange={(e) => setDraft({ ...draft, onceTime: e.target.value })}
                    />
                  </label>
                </>
              ) : null}
            </fieldset>
            <label>
              検索範囲
              <select
                value={
                  scopeOptions.find(
                    (scope) =>
                      scope.path.replace(/\//g, "\\").toLowerCase() ===
                      draft.pathPrefix.replace(/\//g, "\\").toLowerCase(),
                  )?.path ?? draft.pathPrefix
                }
                onChange={(e) => setDraft({ ...draft, pathPrefix: e.target.value })}
              >
                <option value="">指定なし（横断）</option>
                {scopeOptions.map((scope) => (
                  <option key={scope.path} value={scope.path}>
                    {scope.path.startsWith("mailfolder:")
                      ? scope.label
                      : scope.label && scope.label !== scope.path
                        ? `${scope.label}（${scope.path}）`
                        : scope.path}
                  </option>
                ))}
                {draft.pathPrefix &&
                !scopeOptions.some(
                  (scope) =>
                    scope.path.replace(/\//g, "\\").toLowerCase() ===
                    draft.pathPrefix.replace(/\//g, "\\").toLowerCase(),
                ) ? (
                  <option value={draft.pathPrefix}>{draft.pathPrefix}</option>
                ) : null}
              </select>
            </label>
            <fieldset>
              <legend>確認待ち</legend>
              <label>
                <input
                  type="radio"
                  name="pendingMode"
                  checked={draft.pendingMode === "always"}
                  onChange={() => setDraft({ ...draft, pendingMode: "always" })}
                />
                毎回確認待ちにする
              </label>
              <label>
                <input
                  type="radio"
                  name="pendingMode"
                  checked={draft.pendingMode === "on_findings"}
                  onChange={() => setDraft({ ...draft, pendingMode: "on_findings" })}
                />
                変化・該当があるときだけ確認待ちにする
              </label>
            </fieldset>
            <label className="routines-enable">
              <input
                type="checkbox"
                checked={draft.enabled}
                onChange={(e) => setDraft({ ...draft, enabled: e.target.checked })}
              />
              この行動予定をオンにする
            </label>
            <div className="routines-actions">
              {routineDirty ? (
                <span className="routines-unsaved" role="status">
                  未保存
                </span>
              ) : null}
              <button type="submit" className="routines-btn primary btn btn-primary" disabled={busy}>
                保存
              </button>
              {selected ? (
                <button
                  type="button"
                  className="routines-btn btn btn-secondary"
                  onClick={() => {
                    setEditing(false);
                    const next = parseSchedule(selected);
                    setDraft(next);
                    setMinutesText(String(next.minutes));
                  }}
                >
                  キャンセル
                </button>
              ) : null}
            </div>
          </form>
        )}
      </main>
      {confirmDialog}
    </div>
  );
}
