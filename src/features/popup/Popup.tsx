import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { formatExportBody } from "../notes/exportNoteText";
import ChatDestPicker, { attachToChat } from "../chat/ChatDestPicker";
import NoteDestPicker, { keepToNote } from "../notes/NoteDestPicker";
import { highlightText } from "../search/highlightText";
import {
  formatMailScopeLabel,
  isChatworkHit,
  isOutlookHit,
  isRemoteOnlyScope,
  parentDir,
  REMOTE_ONLY_SCOPE,
  scopeChipLabel,
} from "../preview/hitMeta";
import {
  decidePopupKey,
  effectivePublicRoot,
  extFilterShortLabel,
  folderFilterLabel,
  hitDateLabel,
  hitLocation,
  hitTypeLabel,
  isStatuteHit,
  INPUT_SUGGEST_HINT,
  inputSuggestHintVisible,
  isInternalIdPath,
  isSuggestOverlayVisible,
  popupKeyPreventsDefault,
  scoreLevel,
  selectedHitLabel,
  suggestOverlayHint,
} from "./popupModel";
import { loadShotSeed } from "./popupShot";
import { openPreview } from "../preview/openPreview";
import { IconPreview } from "../preview/previewIcons";
import { useWindowFontSize } from "../settings/windowFontSize";
import { decideAppKey, modalBlocksAppKeys } from "../../appKeys";
import { chatUnreadAriaLabel, chatUnreadBadgeLabel } from "../chat/chatUnreadBadge";
import { useChatUnread } from "../chat/useChatUnread";
import { pendingAriaLabel, pendingBadgeLabel } from "../routines/pendingBadge";
import { usePendingCount } from "../routines/usePendingCount";
import type {
  ParagraphHit,
  PreviewRescopePayload,
  SearchHit,
} from "../preview/types";
import {
  dictionaryWordFromSelection,
  selectionIsQuoted,
  toggleAdjacentQuotes,
} from "./queryEdit";
import { isInteractiveTarget } from "../../components/isInteractiveTarget";
import OcrProgressHint from "../ocr/OcrProgressHint";
import "./popup.css";
import "../routines/pendingBadge.css";

export type { ParagraphHit, SearchHit };

function HitActionIcon({ children }: { children: ReactNode }) {
  return (
    <svg
      className="hit-action-icon"
      viewBox="0 0 16 16"
      width="14"
      height="14"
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

function IconOpenFile() {
  return (
    <HitActionIcon>
      <path d="M9 2.5h4.5V7" />
      <path d="M13.5 2.5 7 9" />
      <path d="M7.5 3.5H3.75A1.25 1.25 0 0 0 2.5 4.75v7.5A1.25 1.25 0 0 0 3.75 13.5h7.5a1.25 1.25 0 0 0 1.25-1.25V8.5" />
    </HitActionIcon>
  );
}

function IconRescope() {
  return (
    <HitActionIcon>
      <circle cx="7" cy="7" r="4" />
      <path d="m13 13-2.5-2.5" />
    </HitActionIcon>
  );
}

function IconFolder() {
  return (
    <HitActionIcon>
      <path d="M2.5 5.25A1.25 1.25 0 0 1 3.75 4h2.3l1.2 1.5h5A1.25 1.25 0 0 1 13.5 6.75v4.5A1.25 1.25 0 0 1 12.25 12.5H3.75A1.25 1.25 0 0 1 2.5 11.25v-6Z" />
    </HitActionIcon>
  );
}

function IconKeep() {
  return (
    <HitActionIcon>
      <path d="M5 2.5h6v6.5l-3 2-3-2V2.5Z" />
      <path d="M8 11v2.5" />
    </HitActionIcon>
  );
}

function IconChat() {
  return (
    <HitActionIcon>
      <path d="M3.25 3.5h9.5A1.25 1.25 0 0 1 14 4.75v5.25A1.25 1.25 0 0 1 12.75 11.25H8.1L4.75 13.5v-2.25H3.25A1.25 1.25 0 0 1 2 10V4.75A1.25 1.25 0 0 1 3.25 3.5Z" />
    </HitActionIcon>
  );
}

function IconNotes() {
  return (
    <HitActionIcon>
      <path d="M3.5 3.25h9A1.25 1.25 0 0 1 13.75 4.5v7A1.25 1.25 0 0 1 12.5 12.75h-9A1.25 1.25 0 0 1 2.25 11.5v-7A1.25 1.25 0 0 1 3.5 3.25Z" />
      <path d="M5.25 6.25h5.5" />
      <path d="M5.25 8.75h4" />
    </HitActionIcon>
  );
}

function IconRoutines() {
  return (
    <HitActionIcon>
      <circle cx="8" cy="8" r="5.25" />
      <path d="M8 5.25V8l2 1.25" />
    </HitActionIcon>
  );
}

function IconSettings() {
  return (
    <svg
      className="hit-action-icon"
      viewBox="0 0 24 24"
      width="14"
      height="14"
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

function OverlayCloseBtn({ onClose }: { onClose: () => void }) {
  return (
    <button
      type="button"
      className="popup-overlay-close btn btn-text"
      title="閉じる (Esc)"
      aria-label="閉じる"
      onMouseDown={(e) => {
        e.preventDefault();
        e.stopPropagation();
      }}
      onClick={(e) => {
        e.stopPropagation();
        onClose();
      }}
    >
      ×
    </button>
  );
}

function HitUnitCard({
  label,
  snippet,
  query,
  highlightTerms,
  previewTitle,
  onPreview,
  onKeep,
  onChat,
}: {
  label: string;
  snippet: string;
  query: string;
  highlightTerms?: string[];
  previewTitle: string;
  onPreview: () => void;
  onKeep: (id: "new" | string) => void;
  onChat: (id: "new" | string) => void;
}) {
  return (
    <li className="hit-paragraph">
      <button
        type="button"
        className="hit-paragraph-btn btn btn-text"
        title={previewTitle}
        onClick={(e) => {
          e.stopPropagation();
          onPreview();
        }}
      >
        {label ? (
          <span className="hit-paragraph-label">{label}</span>
        ) : null}
        <span className="hit-paragraph-snippet">
          {highlight(snippet, query, highlightTerms)}
        </span>
      </button>
      <NoteDestPicker
        buttonClassName="hit-paragraph-keep"
        title="ノートにキープ"
        ariaLabel="ノートにキープ"
        onPick={onKeep}
      >
        <IconKeep />
      </NoteDestPicker>
      <ChatDestPicker
        buttonClassName="hit-paragraph-keep"
        title="チャットに送る"
        ariaLabel="チャットに送る"
        onPick={onChat}
      >
        <IconChat />
      </ChatDestPicker>
    </li>
  );
}

/** Document with folded corner — file-type filter toolbar button. */
function IconFileType() {
  return (
    <HitActionIcon>
      <path d="M4.25 2.5h5.25L12.5 5.5v7.25A1.25 1.25 0 0 1 11.25 14h-7A1.25 1.25 0 0 1 3 12.75v-9A1.25 1.25 0 0 1 4.25 2.5Z" />
      <path d="M9.5 2.5V5h2.75" />
      <path d="M5.5 8h5" />
      <path d="M5.5 10.5h5" />
    </HitActionIcon>
  );
}

function IconCalendar() {
  return (
    <HitActionIcon>
      <rect x="2.5" y="3.5" width="11" height="10" rx="1.25" />
      <path d="M2.5 6.5h11" />
      <path d="M5.5 2.5v2" />
      <path d="M10.5 2.5v2" />
    </HitActionIcon>
  );
}

type ResizeDirection =
  | "East"
  | "North"
  | "NorthEast"
  | "NorthWest"
  | "South"
  | "SouthEast"
  | "SouthWest"
  | "West";

type SearchPayload = {
  query: string;
  hits: SearchHit[];
  searching?: boolean;
};

type SearchWordRow = { id: number; word: string; reading?: string; posLabel?: string };

type SearchTermSuggestion = {
  term: string;
  displayPrefix: string;
  displayRest: string;
  kind: string;
  score: number;
  fromHistory?: boolean;
  fromRegistered?: boolean;
};

type SearchScopeRow = { path: string; label: string; isRoot: boolean };

type IndexedFolder = { path: string; publicPath?: string; enabled: boolean };

type SearchScopesResult = { recent: SearchScopeRow[]; scopes: SearchScopeRow[] };

type FileTypeOption = { id: string; label: string; exts: string[] };

const FILE_TYPE_OPTIONS: FileTypeOption[] = [
  { id: "pdf", label: "PDF", exts: ["pdf"] },
  { id: "docx", label: "Word (docx)", exts: ["docx"] },
  { id: "doc", label: "Word (doc)", exts: ["doc"] },
  { id: "xlsx", label: "Excel (xlsx)", exts: ["xlsx"] },
  { id: "xls", label: "Excel (xls)", exts: ["xls"] },
  { id: "txt", label: "テキスト", exts: ["txt"] },
  { id: "md", label: "Markdown", exts: ["md", "markdown"] },
  { id: "html", label: "HTML", exts: ["html", "htm"] },
  { id: "json", label: "JSON", exts: ["json"] },
  { id: "jtd", label: "JTD", exts: ["jtd"] },
];

function extsFromFilterKeys(keys: string[]): string[] | null {
  const out: string[] = [];
  for (const key of keys) {
    const opt = FILE_TYPE_OPTIONS.find((o) => o.id === key);
    if (!opt) continue;
    for (const e of opt.exts) {
      if (!out.includes(e)) out.push(e);
    }
  }
  return out.length ? out : null;
}

function extFilterChipLabel(keys: string[]): string {
  return keys
    .map((id) => FILE_TYPE_OPTIONS.find((o) => o.id === id)?.label)
    .filter(Boolean)
    .join(" · ");
}

function ymd(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

function formatYmdSlash(iso: string): string {
  const [y, m, d] = iso.split("-");
  if (!y || !m || !d) return iso;
  return `${y}/${m}/${d}`;
}

function addMonths(d: Date, n: number): Date {
  const x = new Date(d.getFullYear(), d.getMonth() + n, d.getDate());
  return x;
}

function dateChipLabel(
  after: string | null,
  before: string | null,
  preset: string | null,
): string {
  if (preset) return preset;
  if (after && before) {
    return after === before
      ? formatYmdSlash(after)
      : `${formatYmdSlash(after)} – ${formatYmdSlash(before)}`;
  }
  if (after) return `${formatYmdSlash(after)}〜`;
  if (before) return `〜${formatYmdSlash(before)}`;
  return "時期";
}

const SEARCH_DEBOUNCE_MS = 450;
const HINT_HOVER_MS = 500;
const KEEP_TOAST_MS = 5000;

type KeepNoticeAction = "notes" | "chat";

type KeepNotice = {
  text: string;
  action: KeepNoticeAction | null;
};

const SCOPE_CHIP_LABEL_MAX = 36;

/** Shorten long chip labels for display; full value stays in title/tooltip. */
function truncateChipLabel(label: string, max = SCOPE_CHIP_LABEL_MAX): string {
  const chars = Array.from(label);
  if (chars.length <= max) return label;
  if (max <= 1) return "…";
  const head = Math.ceil((max - 1) * 0.55);
  const tail = Math.max(1, max - 1 - head);
  return `${chars.slice(0, head).join("")}…${chars.slice(-tail).join("")}`;
}

/** Shared highlighter (Popup + Notes). */
const highlight = highlightText;

type RelatedEvent = {
  start: string;
  end: string;
  allDay: boolean;
  subject: string;
  location: string;
  organizer: string;
  attendees: string;
  categories: string;
  body: string;
  calendarName: string;
  private: boolean;
};

export default function Popup() {
  const fontSize = useWindowFontSize();
  const pendingCount = usePendingCount();
  const pendingBadge = pendingBadgeLabel(pendingCount);
  const chatUnreadCount = useChatUnread().count;
  const chatUnreadBadge = chatUnreadBadgeLabel(chatUnreadCount);
  const [shotSeed] = useState(() => loadShotSeed());
  const [query, setQuery] = useState(shotSeed?.query ?? "");
  const [hits, setHits] = useState<SearchHit[]>(shotSeed?.hits ?? []);
  const [related, setRelated] = useState<RelatedEvent[]>([]);
  const [relatedOpen, setRelatedOpen] = useState(false);
  const [relatedRow, setRelatedRow] = useState<number | null>(null);
  const [index, setIndex] = useState(0);
  const [maximized, setMaximized] = useState(false);
  const [searching, setSearching] = useState(false);
  const [actionError, setActionError] = useState("");
  const [keepNotice, setKeepNotice] = useState<KeepNotice | null>(null);
  const keepNoticeRef = useRef<KeepNotice | null>(null);
  keepNoticeRef.current = keepNotice;
  const keepNoticeHoverRef = useRef(false);
  const keepNoticeWindowHoldRef = useRef(false);
  const [folderPickerOpen, setFolderPickerOpen] = useState(false);
  const [extPickerOpen, setExtPickerOpen] = useState(false);
  const [datePickerOpen, setDatePickerOpen] = useState(false);
  const [dateAfter, setDateAfter] = useState<string | null>(null);
  const [dateBefore, setDateBefore] = useState<string | null>(null);
  const [datePreset, setDatePreset] = useState<string | null>(null);
  const [hintOpen, setHintOpen] = useState(false);
  const [selectChip, setSelectChip] = useState<{
    start: number;
    end: number;
  } | null>(null);
  const [searchWords, setSearchWords] = useState<SearchWordRow[]>([]);
  const [suggestions, setSuggestions] = useState<SearchTermSuggestion[]>(
    shotSeed?.suggestions ?? [],
  );
  const [suggestIndex, setSuggestIndex] = useState(0);
  const [suggestHighlightActive, setSuggestHighlightActive] = useState(false);
  const [suggestOpen, setSuggestOpen] = useState(shotSeed?.mode === "enter");
  const [searchScopes, setSearchScopes] = useState<SearchScopeRow[]>([]);
  const [recentScopes, setRecentScopes] = useState<SearchScopeRow[]>([]);
  const [remoteScopeAvailable, setRemoteScopeAvailable] = useState(false);
  const [scopeFilter, setScopeFilter] = useState("");
  const [scopePath, setScopePath] = useState<string | null>(shotSeed?.scopePath ?? null);
  const [scopeLabel, setScopeLabel] = useState<string | null>(
    shotSeed?.scopeLabel ?? null,
  );
  const [extFilterKeys, setExtFilterKeys] = useState<string[]>(
    shotSeed?.extFilterKeys ?? [],
  );
  const [folderRoots, setFolderRoots] = useState<string[]>(shotSeed?.roots ?? []);
  const [expandedParas, setExpandedParas] = useState<
    Record<string, ParagraphHit[]>
  >({});
  const inputRef = useRef<HTMLInputElement>(null);
  const scopeFilterRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const queryRowRef = useRef<HTMLDivElement>(null);
  const debounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hintTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const keepTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const searchSeq = useRef(0);
  const scopePathRef = useRef<string | null>(null);
  const extFilterRef = useRef<string[]>([]);
  const dateAfterRef = useRef<string | null>(null);
  const dateBeforeRef = useRef<string | null>(null);
  const imeComposingRef = useRef(false);
  const skipSelectChipRef = useRef(false);
  const suggestionsRef = useRef<SearchTermSuggestion[]>(shotSeed?.suggestions ?? []);
  const suggestionsForQueryRef = useRef<string | null>(shotSeed ? shotSeed.query : null);
  const hitsRef = useRef<SearchHit[]>(shotSeed?.hits ?? []);
  const resultNavStartedRef = useRef(false);
  const suggestSeq = useRef(0);
  suggestionsRef.current = suggestions;
  hitsRef.current = hits;

  useEffect(() => {
    scopePathRef.current = scopePath;
  }, [scopePath]);

  useEffect(() => {
    extFilterRef.current = extFilterKeys;
  }, [extFilterKeys]);

  useEffect(() => {
    dateAfterRef.current = dateAfter;
  }, [dateAfter]);

  useEffect(() => {
    dateBeforeRef.current = dateBefore;
  }, [dateBefore]);

  useEffect(() => {
    if (shotSeed) return;
    const win = getCurrentWindow();
    let unlisten: (() => void) | undefined;
    void win.isMaximized().then(setMaximized).catch(() => {});
    void win
      .onResized(() => {
        void win.isMaximized().then(setMaximized).catch(() => {});
      })
      .then((fn) => {
        unlisten = fn;
      });
    return () => {
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (shotSeed) return;
    let unlisten: (() => void) | undefined;
    listen("search-words-updated", () => {
      void invoke<SearchWordRow[]>("list_search_words")
        .then(setSearchWords)
        .catch(console.error);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  const openHitPreview = useCallback(
    (hit: SearchHit, paragraphId?: string) => {
      void openPreview({
        origin: "search",
        path: hit.path,
        paragraphId: paragraphId ?? hit.id,
        query: query.trim() || undefined,
        highlightTerms: hit.highlightTerms,
        source: hit.source,
        title: hit.title,
        fallbackBody: hit.previewText,
      });
    },
    [query],
  );

  const loadRelated = useCallback(
    async (
      q: string,
      seq: number,
      after: string | null,
      before: string | null,
    ) => {
      const trimmed = q.trim();
      if (!trimmed) {
        if (seq === searchSeq.current) setRelated([]);
        return;
      }
      let enabled = false;
      try {
        const s = await invoke<{ calendarEnabled?: boolean }>("get_settings");
        enabled = !!s.calendarEnabled;
      } catch {
        enabled = false;
      }
      if (!enabled) {
        if (seq === searchSeq.current) {
          setRelated([]);
          setRelatedOpen(false);
          setRelatedRow(null);
        }
        return;
      }
      try {
        const rows = await invoke<RelatedEvent[]>("calendar_related", {
          query: trimmed,
          dateAfter: after,
          dateBefore: before,
        });
        if (seq !== searchSeq.current) return;
        setRelated(rows);
        setRelatedOpen(false);
        setRelatedRow(null);
      } catch {
        if (seq === searchSeq.current) setRelated([]);
      }
    },
    [],
  );

  const runSearch = useCallback(
    async (q: string, pathPrefix?: string | null, exts?: string[] | null) => {
      const seq = ++searchSeq.current;
      const trimmed = q.trim();
      if (!trimmed) {
        if (seq === searchSeq.current) {
          setHits([]);
          setRelated([]);
          setIndex(0);
          setSearching(false);
        }
        return;
      }
      setSearching(true);
      const prefix = pathPrefix !== undefined ? pathPrefix : scopePathRef.current;
      const extList =
        exts !== undefined ? exts : extsFromFilterKeys(extFilterRef.current);
      try {
        const next = await invoke<SearchHit[]>("search_query", {
          query: trimmed,
          pathPrefix: prefix && prefix.trim() ? prefix.trim() : null,
          exts: extList && extList.length ? extList : null,
          dateAfter: dateAfterRef.current,
          dateBefore: dateBeforeRef.current,
        });
        if (seq !== searchSeq.current) return;
        setActionError("");
        setHits(next);
        setIndex(0);
        setExpandedParas({});
        void loadRelated(
          trimmed,
          seq,
          dateAfterRef.current,
          dateBeforeRef.current,
        );
        void invoke("record_search_query", { query: trimmed }).catch(console.error);
      } catch (e) {
        console.error(e);
        if (seq !== searchSeq.current) return;
        setHits([]);
        const msg =
          typeof e === "string"
            ? e
            : e instanceof Error
              ? e.message
              : e && typeof e === "object" && "message" in e
                ? String((e as { message: unknown }).message)
                : String(e);
        setActionError(msg);
      } finally {
        if (seq === searchSeq.current) {
          setSearching(false);
        }
      }
    },
    [loadRelated],
  );

  const scheduleSearch = useCallback(
    (q: string, pathPrefix?: string | null) => {
      if (imeComposingRef.current) return;
      if (debounceRef.current) clearTimeout(debounceRef.current);
      debounceRef.current = setTimeout(() => {
        void runSearch(q, pathPrefix);
      }, SEARCH_DEBOUNCE_MS);
    },
    [runSearch],
  );

  const clearScope = useCallback(() => {
    setScopePath(null);
    setScopeLabel(null);
    scopePathRef.current = null;
  }, []);

  const clearExtFilter = useCallback(() => {
    setExtFilterKeys([]);
    extFilterRef.current = [];
  }, []);

  const applyExtFilter = useCallback(
    (keys: string[]) => {
      setExtFilterKeys(keys);
      extFilterRef.current = keys;
      if (debounceRef.current) clearTimeout(debounceRef.current);
      void runSearch(query, undefined, extsFromFilterKeys(keys));
      requestAnimationFrame(() => {
        inputRef.current?.focus();
      });
    },
    [query, runSearch],
  );

  const toggleExtFilterKey = useCallback(
    (id: string) => {
      const next = extFilterRef.current.includes(id)
        ? extFilterRef.current.filter((k) => k !== id)
        : [...extFilterRef.current, id];
      applyExtFilter(next);
    },
    [applyExtFilter],
  );

  const applyScope = useCallback(
    (path: string | null, label: string | null) => {
      setScopePath(path);
      setScopeLabel(label);
      scopePathRef.current = path;
      setFolderPickerOpen(false);
      setScopeFilter("");
      if (debounceRef.current) clearTimeout(debounceRef.current);
      if (path && path.trim() && !isRemoteOnlyScope(path)) {
        const chip = scopeChipLabel(path, label);
        void invoke("push_recent_search_scope", {
          path,
          label: chip,
        }).catch((e) => console.error(e));
      }
      void runSearch(query, path);
      requestAnimationFrame(() => {
        inputRef.current?.focus();
      });
    },
    [query, runSearch],
  );

  const applyScopeRef = useRef(applyScope);
  applyScopeRef.current = applyScope;

  useEffect(() => {
    if (shotSeed) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<PreviewRescopePayload>("preview-rescope", (event) => {
      applyScopeRef.current(event.payload.pathPrefix, event.payload.label);
      void invoke("show_popup_window").catch(console.error);
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const rescopeToHitFolder = useCallback(
    (hit: SearchHit) => {
      if (isStatuteHit(hit)) return;
      if (isOutlookHit(hit)) {
        const folder = (hit.mailFolder ?? "").trim();
        if (!folder) {
          setActionError(
            "このメールの Outlook フォルダ名が不明なため、フォルダ内検索できません。",
          );
          return;
        }
        applyScope(`mailfolder:${folder}`, formatMailScopeLabel(folder));
        return;
      }
      const dir = parentDir(hit.path);
      if (!dir) return;
      applyScope(dir, scopeChipLabel(dir));
    },
    [applyScope],
  );

  useEffect(() => {
    if (shotSeed) return;
    let unlisten: (() => void) | undefined;
    listen<SearchPayload>("search-results", (event) => {
      if (debounceRef.current) clearTimeout(debounceRef.current);
      searchSeq.current += 1;
      clearScope();
      clearExtFilter();
      setDateAfter(null);
      setDateBefore(null);
      setDatePreset(null);
      dateAfterRef.current = null;
      dateBeforeRef.current = null;
      setQuery(event.payload.query);
      setHits(event.payload.hits);
      const seq = searchSeq.current;
      void loadRelated(event.payload.query, seq, null, null);
      setIndex(0);
      resultNavStartedRef.current = false;
      setActionError("");
      setSearching(Boolean(event.payload.searching));
      setFolderPickerOpen(false);
      setExtPickerOpen(false);
      setDatePickerOpen(false);
      setSuggestOpen(false);
      setSelectChip(null);
      skipSelectChipRef.current = true;
      // Allow edit immediately after shortcut search
      requestAnimationFrame(() => {
        inputRef.current?.focus();
        inputRef.current?.select();
      });
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
      if (debounceRef.current) clearTimeout(debounceRef.current);
    };
  }, [clearScope, clearExtFilter, loadRelated]);

  useEffect(() => {
    if (shotSeed) return;
    void invoke<SearchWordRow[]>("list_search_words")
      .then(setSearchWords)
      .catch(console.error);
  }, [shotSeed]);

  useEffect(() => {
    if (shotSeed) return;
    let cancelled = false;
    void invoke<IndexedFolder[]>("list_folders")
      .then((rows) => {
        if (cancelled) return;
        setFolderRoots(
          rows
            .filter((row) => row.enabled)
            .map((row) => effectivePublicRoot(row.path, row.publicPath ?? "")),
        );
      })
      .catch((e) => console.error(e));
    return () => {
      cancelled = true;
    };
  }, [shotSeed]);

  useEffect(() => {
    if (!folderPickerOpen && !extPickerOpen && !datePickerOpen && !suggestOpen) {
      return;
    }
    const onPointerDown = (e: MouseEvent) => {
      if (queryRowRef.current?.contains(e.target as Node)) return;
      setFolderPickerOpen(false);
      setExtPickerOpen(false);
      setDatePickerOpen(false);
      setSuggestOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, [folderPickerOpen, extPickerOpen, datePickerOpen, suggestOpen]);

  const armKeepNoticeTimer = useCallback(() => {
    if (keepTimerRef.current) clearTimeout(keepTimerRef.current);
    keepTimerRef.current = setTimeout(() => {
      if (keepNoticeHoverRef.current || keepNoticeWindowHoldRef.current) return;
      setKeepNotice(null);
    }, KEEP_TOAST_MS);
  }, []);

  const showKeepNotice = useCallback(
    (text: string, action: KeepNoticeAction | null = null) => {
      setKeepNotice({ text, action });
      keepNoticeHoverRef.current = false;
      keepNoticeWindowHoldRef.current = false;
      armKeepNoticeTimer();
    },
    [armKeepNoticeTimer],
  );

  const pauseKeepNoticeTimer = useCallback(() => {
    if (keepTimerRef.current) {
      clearTimeout(keepTimerRef.current);
      keepTimerRef.current = null;
    }
  }, []);

  const resumeKeepNoticeTimer = useCallback(() => {
    if (keepNoticeHoverRef.current || keepNoticeWindowHoldRef.current) return;
    if (keepNoticeRef.current) armKeepNoticeTimer();
  }, [armKeepNoticeTimer]);

  const holdKeepNotice = useCallback(() => {
    keepNoticeHoverRef.current = true;
    pauseKeepNoticeTimer();
  }, [pauseKeepNoticeTimer]);

  const releaseKeepNotice = useCallback(() => {
    keepNoticeHoverRef.current = false;
    resumeKeepNoticeTimer();
  }, [resumeKeepNoticeTimer]);

  useEffect(() => {
    return () => {
      if (keepTimerRef.current) clearTimeout(keepTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (shotSeed) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    try {
      void getCurrentWindow()
        .onFocusChanged((event) => {
          if (!keepNoticeRef.current) return;
          if (!event.payload) {
            keepNoticeWindowHoldRef.current = true;
            pauseKeepNoticeTimer();
            return;
          }
          keepNoticeWindowHoldRef.current = false;
          resumeKeepNoticeTimer();
        })
        .then((fn) => {
          if (cancelled) fn();
          else unlisten = fn;
        });
    } catch {
      /* tests may omit the window API */
    }
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [pauseKeepNoticeTimer, resumeKeepNoticeTimer, shotSeed]);

  const hideHint = useCallback(() => {
    if (hintTimerRef.current) {
      clearTimeout(hintTimerRef.current);
      hintTimerRef.current = null;
    }
    setHintOpen(false);
  }, []);

  const scheduleHint = useCallback(() => {
    if (imeComposingRef.current || selectChip) {
      hideHint();
      return;
    }
    if (hintTimerRef.current) clearTimeout(hintTimerRef.current);
    hintTimerRef.current = setTimeout(() => setHintOpen(true), HINT_HOVER_MS);
  }, [hideHint, selectChip]);

  const syncSelectChip = useCallback(() => {
    const input = inputRef.current;
    if (!input || imeComposingRef.current) {
      setSelectChip(null);
      return;
    }
    if (skipSelectChipRef.current) {
      setSelectChip(null);
      return;
    }
    const start = input.selectionStart ?? 0;
    const end = input.selectionEnd ?? 0;
    if (end > start) {
      setSelectChip({ start, end });
      setSuggestOpen(false);
      hideHint();
    } else {
      setSelectChip(null);
    }
  }, [hideHint]);

  const applyQuoteToggle = useCallback(() => {
    if (!selectChip) return;
    const next = toggleAdjacentQuotes(query, selectChip.start, selectChip.end);
    if (next == null) return;
    setQuery(next);
    setSelectChip(null);
    scheduleSearch(next);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, [query, scheduleSearch, selectChip]);

  const registerSelectedWord = useCallback(async () => {
    if (!selectChip) return;
    const word = dictionaryWordFromSelection(
      query,
      selectChip.start,
      selectChip.end,
    );
    if (!word) {
      setActionError("登録する検索語が空です");
      return;
    }
    try {
      await invoke("add_search_word", { word });
      const words = await invoke<SearchWordRow[]>("list_search_words");
      setSearchWords(words);
      setActionError("");
      setSelectChip(null);
      scheduleSearch(query);
    } catch (e) {
      setActionError(String(e));
    }
  }, [query, scheduleSearch, selectChip]);

  const refreshSuggestions = useCallback(async (q: string) => {
    const seq = ++suggestSeq.current;
    if (imeComposingRef.current) {
      suggestionsRef.current = [];
      suggestionsForQueryRef.current = q;
      setSuggestOpen(false);
      setSuggestions([]);
      return;
    }
    try {
      const next = await invoke<SearchTermSuggestion[]>("suggest_search_terms", {
        query: q,
      });
      if (seq !== suggestSeq.current) return;
      suggestionsRef.current = next;
      suggestionsForQueryRef.current = q;
      setSuggestions(next);
      setSuggestIndex(0);
      setSuggestHighlightActive(false);
      setSuggestOpen((open) => open && next.length > 0);
    } catch (e) {
      console.error(e);
      if (seq !== suggestSeq.current) return;
      suggestionsRef.current = [];
      suggestionsForQueryRef.current = q;
      setSuggestions([]);
      setSuggestOpen(false);
    }
  }, []);

  const openSuggestionsFromKey = useCallback(async () => {
    const q = inputRef.current?.value ?? "";
    if (imeComposingRef.current) return;
    if (suggestionsForQueryRef.current === q && suggestionsRef.current.length > 0) {
      setSuggestIndex(0);
      setSuggestHighlightActive(false);
      setSelectChip(null);
      setSuggestOpen(true);
      return;
    }
    if (suggestionsForQueryRef.current === q) {
      resultNavStartedRef.current = true;
      setIndex((i) => Math.min(i + 1, Math.max(hitsRef.current.length - 1, 0)));
      return;
    }
    const seq = ++suggestSeq.current;
    try {
      const next = await invoke<SearchTermSuggestion[]>("suggest_search_terms", {
        query: q,
      });
      if (seq !== suggestSeq.current) return;
      if ((inputRef.current?.value ?? "") !== q) return;
      suggestionsRef.current = next;
      suggestionsForQueryRef.current = q;
      setSuggestions(next);
      setSuggestIndex(0);
      setSuggestHighlightActive(false);
      if (next.length > 0) {
        setSelectChip(null);
        setSuggestOpen(true);
      } else {
        setSuggestOpen(false);
        resultNavStartedRef.current = true;
        setIndex((i) => Math.min(i + 1, Math.max(hitsRef.current.length - 1, 0)));
      }
    } catch (e) {
      console.error(e);
    }
  }, []);

  const applySuggestion = useCallback(
    (sug: SearchTermSuggestion) => {
      const q = query;
      const delimRe = /[\s\u3000,\uFF0C\u3001]/;
      let next: string;
      if (sug.kind === "prefix") {
        const chars = Array.from(q);
        let end = chars.length;
        while (end > 0 && delimRe.test(chars[end - 1]!)) end -= 1;
        let start = end;
        while (
          start > 0 &&
          !delimRe.test(chars[start - 1]!) &&
          chars[start - 1] !== '"'
        ) {
          start -= 1;
        }
        const tokenRaw = chars.slice(start, end).join("");
        const exclude = tokenRaw.startsWith("-");
        const applied = exclude ? `-${sug.term}` : sug.term;
        next = `${chars.slice(0, start).join("")}${applied}`;
      } else {
        const trimmed = q.trimEnd();
        // If last token is a prefix of the suggestion term, replace it.
        const chars = Array.from(trimmed);
        let end = chars.length;
        let start = end;
        while (
          start > 0 &&
          !delimRe.test(chars[start - 1]!) &&
          chars[start - 1] !== '"'
        ) {
          start -= 1;
        }
        const tokenRaw = chars.slice(start, end).join("").replace(/^-/, "");
        if (tokenRaw && sug.term.startsWith(tokenRaw) && sug.term !== tokenRaw) {
          const exclude = chars.slice(start, end).join("").startsWith("-");
          const applied = exclude ? `-${sug.term}` : sug.term;
          next = `${chars.slice(0, start).join("")}${applied}`;
        } else {
          next = trimmed ? `${trimmed} ${sug.term}` : sug.term;
        }
      }
      setQuery(next);
      setSuggestOpen(false);
      setSuggestHighlightActive(false);
      setSuggestions([]);
      resultNavStartedRef.current = false;
      scheduleSearch(next);
      requestAnimationFrame(() => {
        inputRef.current?.focus();
      });
    },
    [query, scheduleSearch],
  );

  const openFolderPicker = useCallback(async () => {
    try {
      try {
        const s = await invoke<{ remoteUrl?: string; remoteToken?: string }>(
          "get_settings",
        );
        setRemoteScopeAvailable(
          !!(s.remoteUrl?.trim() && s.remoteToken?.trim()),
        );
      } catch {
        setRemoteScopeAvailable(false);
      }
      const trimmed = query.trim();
      const result = await invoke<SearchScopesResult>("list_search_scopes", {
        query: trimmed || null,
      });
      let scopes = result.scopes ?? [];
      try {
        if (trimmed) {
          // With a query: only mail folders that appear in current hits.
          const fromHits = new Set<string>();
          for (const hit of hits) {
            const folder = (hit.mailFolder ?? "").trim();
            if (folder) fromHits.add(folder);
          }
          const mailScopes: SearchScopeRow[] = [...fromHits]
            .sort((a, b) => a.localeCompare(b, "ja"))
            .map((name) => ({
              path: `mailfolder:${name}`,
              label: formatMailScopeLabel(name),
              isRoot: true,
            }));
          scopes = [...scopes, ...mailScopes];
        } else {
          // No query: append selected mail folders after file scopes.
          const mailNames = await invoke<string[]>("mail_list_selected_folder_names");
          const mailScopes: SearchScopeRow[] = (mailNames ?? []).map((name) => ({
            path: `mailfolder:${name}`,
            label: formatMailScopeLabel(name),
            isRoot: true,
          }));
          scopes = [...scopes, ...mailScopes];
        }
      } catch {
        // Outlook mail not configured — ignore
      }
      setRecentScopes(result.recent ?? []);
      setSearchScopes(scopes);
      setExtPickerOpen(false);
      setDatePickerOpen(false);
      setSuggestOpen(false);
      setScopeFilter("");
      setFolderPickerOpen(true);
      requestAnimationFrame(() => {
        scopeFilterRef.current?.focus();
      });
    } catch (e) {
      console.error(e);
      setActionError(String(e));
    }
  }, [query, hits]);

  const openExtPicker = useCallback(() => {
    setFolderPickerOpen(false);
    setDatePickerOpen(false);
    setSuggestOpen(false);
    setExtPickerOpen(true);
  }, []);

  const openDatePicker = useCallback(() => {
    setFolderPickerOpen(false);
    setExtPickerOpen(false);
    setSuggestOpen(false);
    setDatePickerOpen(true);
  }, []);

  const applyDateRange = useCallback(
    (after: string | null, before: string | null, preset: string | null) => {
      setDateAfter(after);
      setDateBefore(before);
      setDatePreset(preset);
      dateAfterRef.current = after;
      dateBeforeRef.current = before;
      if (debounceRef.current) clearTimeout(debounceRef.current);
      void runSearch(query);
      requestAnimationFrame(() => {
        inputRef.current?.focus();
      });
    },
    [query, runSearch],
  );

  const applyDatePreset = useCallback(
    (preset: string) => {
      const today = new Date();
      today.setHours(0, 0, 0, 0);
      const until = ymd(today);
      if (preset === "1週間") {
        const from = new Date(today);
        from.setDate(from.getDate() - 6);
        applyDateRange(ymd(from), until, preset);
        return;
      }
      if (preset === "1か月") {
        applyDateRange(ymd(addMonths(today, -1)), until, preset);
        return;
      }
      if (preset === "3か月") {
        applyDateRange(ymd(addMonths(today, -3)), until, preset);
        return;
      }
      applyDateRange(`${today.getFullYear()}-01-01`, until, "今年");
    },
    [applyDateRange],
  );

  const filteredRecentScopes = useMemo(() => {
    const rows = recentScopes.filter((s) => !isRemoteOnlyScope(s.path));
    const q = scopeFilter.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter(
      (s) =>
        s.label.toLowerCase().includes(q) || s.path.toLowerCase().includes(q),
    );
  }, [recentScopes, scopeFilter]);

  const filteredScopes = useMemo(() => {
    const q = scopeFilter.trim().toLowerCase();
    if (!q) return searchScopes;
    return searchScopes.filter(
      (s) =>
        s.label.toLowerCase().includes(q) || s.path.toLowerCase().includes(q),
    );
  }, [searchScopes, scopeFilter]);

  const openSelected = useCallback(
    async (path?: string) => {
      const hit = path ? hits.find((row) => row.path === path) : hits[index];
      const target = path ?? hit?.path;
      if (!target) return;
      if (hit && isStatuteHit(hit)) {
        openHitPreview(hit);
        return;
      }
      setActionError("");
      try {
        await invoke("open_hit", { path: target });
        setActionError("");
      } catch (e) {
        setActionError(String(e));
      }
    },
    [hits, index, openHitPreview],
  );

  const openFolder = useCallback(
    async (path?: string) => {
      const target = path ?? hits[index]?.path;
      if (!target) return;
      if (
        target.startsWith("outlook:")
        || target.toLowerCase().startsWith("chatwork:")
        || target.toLowerCase().startsWith("statute:")
      ) {
        return;
      }
      setActionError("");
      try {
        await invoke("open_containing_folder", { path: target });
        setActionError("");
      } catch (e) {
        setActionError(String(e));
      }
    },
    [hits, index],
  );

  const openSettings = useCallback(async () => {
    try {
      await invoke("show_settings_window");
    } catch (e) {
      setActionError(String(e));
    }
  }, []);

  const openNotes = useCallback(async () => {
    try {
      await invoke("show_notes_window");
      setActionError("");
    } catch (e) {
      setActionError(String(e));
    }
  }, []);

  const openChat = useCallback(async () => {
    try {
      await invoke("show_chat_window");
      setActionError("");
    } catch (e) {
      setActionError(String(e));
    }
  }, []);

  const openRoutines = useCallback(async () => {
    try {
      await invoke("show_routines_window");
      setActionError("");
    } catch (e) {
      setActionError(String(e));
    }
  }, []);

  const openKeepNoticeDestination = useCallback(async () => {
    const action = keepNotice?.action;
    if (!action) return;
    try {
      await invoke(action === "notes" ? "show_notes_window" : "show_chat_window");
      setActionError("");
    } catch (e) {
      setActionError(String(e));
    }
  }, [keepNotice]);

  const keepParagraph = useCallback(
    async (
      opts: {
        paragraphId: string;
        label?: string;
        page?: number | null;
        snippet?: string;
        body?: string;
        fileHit: SearchHit;
      },
      noteId: "new" | string,
    ) => {
      const { paragraphId, label, page, snippet, body, fileHit } = opts;
      setActionError("");
      try {
        const result = await keepToNote(
          {
            query: query.trim(),
            body: body ?? null,
            snippet: snippet ?? null,
            path: fileHit.path,
            title: fileHit.title,
            source: fileHit.source,
            docKind: fileHit.docKind ?? "",
            paragraphId,
            label: label ?? fileHit.unitLabel ?? "",
            page: page ?? fileHit.page ?? null,
            mailFrom: fileHit.mailFrom ?? "",
            mailDate: fileHit.mailDate ?? "",
            mailFolder: fileHit.mailFolder ?? "",
            highlightTerms: fileHit.highlightTerms ?? [],
          },
          noteId,
        );
        const dest = result.note?.title?.trim() || "無題のノート";
        if (result.created) {
          showKeepNotice(
            result.createdNote
              ? "新しいノートにキープした"
              : `『${dest}』にキープした`,
            "notes",
          );
        } else {
          showKeepNotice(`『${dest}』にすでにキープ済み`, "notes");
        }
      } catch (e) {
        setActionError(String(e));
      }
    },
    [query, showKeepNotice],
  );

  const resolveChatBody = useCallback(
    async (opts: {
      paragraphId: string;
      path: string;
      previewText?: string;
      snippet?: string;
    }): Promise<string> => {
      let body = (opts.previewText ?? "").trim();
      const snippet = (opts.snippet ?? "").trim();
      const looksThin =
        !body || body === snippet || [...body].length < 80;
      if (looksThin && opts.paragraphId) {
        try {
          const hit = await invoke<SearchHit | null>("get_preview", {
            hitId: opts.paragraphId,
          });
          const preview = hit?.previewText?.trim() ?? "";
          if ([...preview].length > [...body].length) {
            body = preview;
          }
        } catch {
          /* keep existing text */
        }
      }
      if (!body) body = snippet;
      return formatExportBody(opts.path, body);
    },
    [],
  );

  const sendHitToChat = useCallback(
    async (
      opts: {
        paragraphId: string;
        path: string;
        title: string;
        previewText?: string;
        snippet?: string;
      },
      threadId: "new" | string,
    ) => {
      setActionError("");
      try {
        const body = await resolveChatBody(opts);
        if (!body.trim()) {
          setActionError(
            "本文が取れませんでした。プレビューを開いてから送ってください。",
          );
          return;
        }
        const result = await attachToChat(
          [
            {
              path: opts.path,
              title: opts.title,
              paragraphId: opts.paragraphId,
              body,
              query: query.trim(),
              origin: "attach",
            },
          ],
          opts.title.trim() || null,
          threadId,
        );
        const dest = result.thread?.title?.trim() || "新しい会話";
        if (result.added > 0) {
          showKeepNotice(
            result.createdThread
              ? "新しいチャットに送った"
              : `『${dest}』に追加した`,
            "chat",
          );
        } else if (result.skipped > 0) {
          showKeepNotice("同じ出典がすでに読込前にあります", "chat");
        } else {
          showKeepNotice("本文が空のため送れませんでした");
        }
      } catch (e) {
        setActionError(String(e));
      }
    },
    [query, resolveChatBody, showKeepNotice],
  );

  const expandHitParagraphs = useCallback(
    async (hit: SearchHit) => {
      if (expandedParas[hit.path]) return;
      try {
        const matches = await invoke<SearchHit[]>("search_path_matches", {
          query: query.trim(),
          path: hit.path,
          source: hit.source || null,
        });
        if (matches.length === 0) {
          setActionError(
            hit.source === "remote"
              ? "追加の段落を取得できませんでした。ホストを同じバージョンにしてください。"
              : "このファイルの追加段落を取得できませんでした。",
          );
          return;
        }
        const paras: ParagraphHit[] = matches.map((m) => ({
          id: m.id,
          label: m.unitLabel || "段落",
          snippet: m.snippet,
          score: m.score,
          page: m.page,
        }));
        setExpandedParas((prev) => ({ ...prev, [hit.path]: paras }));
        setActionError("");
      } catch (e) {
        setActionError(String(e));
      }
    },
    [expandedParas, query],
  );

  const hidePopup = useCallback(async () => {
    clearScope();
    setFolderPickerOpen(false);
    setExtPickerOpen(false);
    setDatePickerOpen(false);
    setSuggestOpen(false);
    setSelectChip(null);
    await invoke("hide_popup");
  }, [clearScope]);

  const closeQueryOverlay = useCallback(() => {
    setFolderPickerOpen(false);
    setExtPickerOpen(false);
    setDatePickerOpen(false);
    setSuggestOpen(false);
    setSelectChip(null);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, []);

  useEffect(() => {
    const active = listRef.current?.querySelector<HTMLElement>(".hit.active");
    active?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [index, hits]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const action = decidePopupKey(
        {
          key: e.key,
          ctrlKey: e.ctrlKey,
          metaKey: e.metaKey,
          shiftKey: e.shiftKey,
          altKey: e.altKey,
          isComposing: e.isComposing,
          keyCode: e.keyCode,
        },
        {
          imeComposing: imeComposingRef.current,
          selectChip: selectChip != null,
          folderPickerOpen,
          extPickerOpen,
          datePickerOpen,
          suggestOpen,
          suggestionCount: suggestions.length,
          query,
          suggestionHighlightActive: suggestHighlightActive,
          caretInInput: document.activeElement === inputRef.current,
          controlFocused:
            e.target !== inputRef.current && isInteractiveTarget(e.target),
          resultNavStarted: resultNavStartedRef.current,
          suggestionsReady: suggestionsForQueryRef.current === query,
        },
      );
      if (popupKeyPreventsDefault(action)) e.preventDefault();
      switch (action) {
        case "ignore":
        case "picker-swallow":
          return;
        case "escape-select-chip":
          setSelectChip(null);
          return;
        case "escape-folder":
          setFolderPickerOpen(false);
          return;
        case "escape-ext":
          setExtPickerOpen(false);
          return;
        case "escape-date":
          setDatePickerOpen(false);
          return;
        case "escape-suggest":
          setSuggestOpen(false);
          setSuggestHighlightActive(false);
          resultNavStartedRef.current = true;
          return;
        case "escape-popup":
          void hidePopup();
          return;
        case "suggest-tab": {
          const sug = suggestions[suggestIndex] ?? suggestions[0];
          if (sug) applySuggestion(sug);
          return;
        }
        case "suggest-highlight-first":
          setSuggestHighlightActive(true);
          setSuggestIndex(0);
          return;
        case "suggest-highlight-last":
          setSuggestHighlightActive(true);
          setSuggestIndex(Math.max(suggestions.length - 1, 0));
          return;
        case "suggest-down":
          setSuggestHighlightActive(true);
          setSuggestIndex((i) => (i + 1) % suggestions.length);
          return;
        case "suggest-up":
          setSuggestHighlightActive(true);
          setSuggestIndex(
            (i) => (i - 1 + suggestions.length) % suggestions.length,
          );
          return;
        case "suggest-enter-close":
          setSuggestOpen(false);
          setSuggestHighlightActive(false);
          resultNavStartedRef.current = true;
          return;
        case "suggest-enter-search": {
          const sug = suggestions[suggestIndex];
          if (sug) applySuggestion(sug);
          return;
        }
        case "suggest-enter-swallow":
          return;
        case "open-suggest":
          void openSuggestionsFromKey();
          return;
        case "result-down":
          resultNavStartedRef.current = true;
          // Otherwise Enter would act on a button clicked earlier, not on the highlight.
          inputRef.current?.focus();
          setIndex((i) => Math.min(i + 1, Math.max(hits.length - 1, 0)));
          return;
        case "result-up":
          resultNavStartedRef.current = true;
          inputRef.current?.focus();
          setIndex((i) => Math.max(i - 1, 0));
          return;
        case "preview": {
          const hit = hits[index];
          if (hit) openHitPreview(hit);
          return;
        }
        case "open-folder": {
          const hit = hits[index];
          if (!hit || (!isOutlookHit(hit) && !isChatworkHit(hit))) void openFolder();
          return;
        }
        case "open-result":
          void openSelected();
          return;
        default:
          return;
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [
    applySuggestion,
    extPickerOpen,
    datePickerOpen,
    folderPickerOpen,
    hidePopup,
    hits,
    index,
    openFolder,
    openHitPreview,
    openSelected,
    openSuggestionsFromKey,
    query,
    selectChip,
    suggestHighlightActive,
    suggestIndex,
    suggestOpen,
    suggestions,
  ]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (modalBlocksAppKeys()) return;
      const action = decideAppKey(e);
      if (action === "save") {
        e.preventDefault();
        return;
      }
      if (action !== "focus-search") return;
      e.preventDefault();
      if (e.repeat) return;
      if (imeComposingRef.current || folderPickerOpen || extPickerOpen) return;
      inputRef.current?.focus();
      inputRef.current?.select();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [extPickerOpen, folderPickerOpen]);

  const minimizeWindow = useCallback(async () => {
    try {
      await getCurrentWindow().minimize();
    } catch (e) {
      setActionError(String(e));
    }
  }, []);

  const toggleMaximizeWindow = useCallback(async () => {
    try {
      const win = getCurrentWindow();
      await win.toggleMaximize();
      setMaximized(await win.isMaximized());
    } catch (e) {
      setActionError(String(e));
    }
  }, []);

  const startWindowDrag = useCallback(async (e: React.MouseEvent) => {
    if (e.button !== 0) return;
    // Don't start window drag from the query input
    if ((e.target as HTMLElement).closest("input, button, textarea")) {
      return;
    }
    hideHint();
    e.preventDefault();
    try {
      await invoke("set_popup_dragging", { dragging: true });
      await getCurrentWindow().startDragging();
    } catch (err) {
      console.error(err);
    } finally {
      await invoke("set_popup_dragging", { dragging: false });
    }
  }, [hideHint]);

  const startWindowResize = useCallback(
    async (e: React.MouseEvent, direction: ResizeDirection) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.stopPropagation();
      try {
        await invoke("set_popup_dragging", { dragging: true });
        await getCurrentWindow().startResizeDragging(direction);
      } catch (err) {
        console.error(err);
      } finally {
        await invoke("set_popup_dragging", { dragging: false });
      }
    },
    [],
  );

  const resizeEdges: { dir: ResizeDirection; className: string }[] = [
    { dir: "North", className: "resize-n" },
    { dir: "South", className: "resize-s" },
    { dir: "East", className: "resize-e" },
    { dir: "West", className: "resize-w" },
    { dir: "NorthEast", className: "resize-ne" },
    { dir: "NorthWest", className: "resize-nw" },
    { dir: "SouthEast", className: "resize-se" },
    { dir: "SouthWest", className: "resize-sw" },
  ];

  const currentHit = hits[index];
  const currentIsMail = currentHit ? isOutlookHit(currentHit) : false;
  const currentIsChatwork = currentHit ? isChatworkHit(currentHit) : false;
  const currentSkipFolder = currentIsMail || currentIsChatwork;
  const suggestOverlayVisible = isSuggestOverlayVisible({
    suggestOpen,
    suggestionCount: suggestions.length,
    folderPickerOpen,
    extPickerOpen,
    datePickerOpen,
    selectChip: selectChip != null,
  });
  const suggestHintVisible = inputSuggestHintVisible({
    overlayVisible: suggestOverlayVisible,
    resultNavStarted: resultNavStartedRef.current,
    suggestionsReady: suggestionsForQueryRef.current === query,
    suggestionCount: suggestions.length,
  });

  return (
    <div className="popup" style={{ fontSize: `${fontSize}px` }}>
      {resizeEdges.map(({ dir, className }) => (
        <div
          key={dir}
          className={`resize-handle ${className}`}
          onMouseDown={(e) => void startWindowResize(e, dir)}
        />
      ))}
      <header className="popup-header" onMouseDown={(e) => void startWindowDrag(e)}>
        <div
          className="popup-titlebar"
          onDoubleClick={(e) => {
            if ((e.target as HTMLElement).closest("button")) return;
            void toggleMaximizeWindow();
          }}
        >
          <span className="popup-titlebar-label">
            <img
              className="popup-titlebar-icon"
              src="/argos-icon.png"
              alt=""
              width={16}
              height={16}
              draggable={false}
            />
            Argos
          </span>
          <div className="popup-window-controls">
            <button
              type="button"
              className="popup-win-btn btn btn-text"
              title="最小化"
              aria-label="最小化"
              onMouseDown={(e) => e.stopPropagation()}
              onClick={() => void minimizeWindow()}
            >
              <svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true">
                <path d="M1 5h8" stroke="currentColor" strokeWidth="1.2" />
              </svg>
            </button>
            <button
              type="button"
              className="popup-win-btn btn btn-text"
              title={maximized ? "元のサイズに戻す" : "最大化"}
              aria-label={maximized ? "元のサイズに戻す" : "最大化"}
              onMouseDown={(e) => e.stopPropagation()}
              onClick={() => void toggleMaximizeWindow()}
            >
              {maximized ? (
                <svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true">
                  <path
                    d="M2.5 3h5v5h-5zm1.5-1.5h5V6.5"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.1"
                  />
                </svg>
              ) : (
                <svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true">
                  <rect
                    x="1.5"
                    y="1.5"
                    width="7"
                    height="7"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.1"
                  />
                </svg>
              )}
            </button>
            <button
              type="button"
              className="popup-win-btn popup-win-btn-close btn btn-text"
              title="閉じる"
              aria-label="閉じる"
              onMouseDown={(e) => e.stopPropagation()}
              onClick={() => void hidePopup()}
            >
              <svg viewBox="0 0 10 10" width="10" height="10" aria-hidden="true">
                <path
                  d="M2 2l6 6M8 2L2 8"
                  stroke="currentColor"
                  strokeWidth="1.2"
                  strokeLinecap="round"
                />
              </svg>
            </button>
          </div>
        </div>
        <div className="popup-kicker">
          検索
          <span className="drag-hint">
            {keepNotice ? (
              <span
                className="popup-keep-notice"
                onMouseEnter={holdKeepNotice}
                onMouseLeave={releaseKeepNotice}
                onFocus={holdKeepNotice}
                onBlur={(event) => {
                  if (event.currentTarget.contains(event.relatedTarget as Node | null)) return;
                  releaseKeepNotice();
                }}
              >
                <span>{keepNotice.text}</span>
                {keepNotice.action ? (
                  <button
                    type="button"
                    className="popup-keep-notice-action btn btn-secondary"
                    onMouseDown={(e) => {
                      e.preventDefault();
                      e.stopPropagation();
                    }}
                    onClick={(e) => {
                      e.stopPropagation();
                      void openKeepNoticeDestination();
                    }}
                  >
                    {keepNotice.action === "notes" ? "ノートを開く" : "チャットを開く"}
                  </button>
                ) : null}
              </span>
            ) : searching ? (
              "検索中…"
            ) : (
              "入力で再検索 / 余白ドラッグで移動"
            )}
          </span>
        </div>
        <div className="popup-query-row" ref={queryRowRef}>
          <div className="popup-query-input-wrap">
            {hintOpen && !selectChip ? (
              <div className="popup-query-hint" role="note">
                <div>スペースまたは , で区切る · &quot;隣接&quot; · -除外</div>
                <div>語をドラッグ → 隣接にする / 辞書登録</div>
              </div>
            ) : null}
            <input
              ref={inputRef}
              className={
                suggestHintVisible
                  ? "popup-query-input has-suggest-hint"
                  : "popup-query-input"
              }
              value={query}
              placeholder={'検索 "隣接" -除外'}
              spellCheck={false}
              onChange={(e) => {
                const next = e.target.value;
                setQuery(next);
                setSelectChip(null);
                setSuggestHighlightActive(false);
                resultNavStartedRef.current = false;
                hideHint();
                scheduleSearch(next);
                if (!folderPickerOpen && !extPickerOpen && !datePickerOpen) {
                  void refreshSuggestions(next);
                } else {
                  setSuggestOpen(false);
                }
              }}
              onFocus={() => {
                if (!query.trim() && !folderPickerOpen && !extPickerOpen && !datePickerOpen) {
                  void refreshSuggestions("");
                }
              }}
              onCompositionStart={() => {
                imeComposingRef.current = true;
                setSuggestOpen(false);
                setSelectChip(null);
                hideHint();
                if (debounceRef.current) {
                  clearTimeout(debounceRef.current);
                  debounceRef.current = null;
                }
              }}
              onCompositionEnd={(e) => {
                imeComposingRef.current = false;
                const next = e.currentTarget.value;
                setQuery(next);
                scheduleSearch(next);
                if (!folderPickerOpen && !extPickerOpen && !datePickerOpen) {
                  void refreshSuggestions(next);
                }
              }}
              onMouseEnter={() => scheduleHint()}
              onMouseLeave={() => hideHint()}
              onMouseDown={(e) => {
                e.stopPropagation();
                skipSelectChipRef.current = false;
              }}
              onMouseUp={() => syncSelectChip()}
              onKeyDown={() => {
                hideHint();
                skipSelectChipRef.current = false;
              }}
              onSelect={() => {
                if (document.activeElement === inputRef.current) {
                  syncSelectChip();
                }
              }}
            />
            {suggestHintVisible ? (
              <span className="popup-input-suggest-hint" aria-hidden="true">
                {INPUT_SUGGEST_HINT}
              </span>
            ) : null}
            {selectChip ? (
              <div className="popup-select-chip" role="toolbar" aria-label="選択した語">
                <button
                  type="button" className="btn btn-secondary"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => applyQuoteToggle()}
                >
                  {selectionIsQuoted(query, selectChip.start, selectChip.end)
                    ? "引用を外す"
                    : "隣接にする"}
                </button>
                {(() => {
                  const word = dictionaryWordFromSelection(
                    query,
                    selectChip.start,
                    selectChip.end,
                  );
                  const registered =
                    !!word && searchWords.some((w) => w.word === word);
                  return (
                    <button
                      type="button" className="btn btn-secondary"
                      disabled={!word || registered}
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => void registerSelectedWord()}
                    >
                      {registered ? "登録済み" : "辞書に登録"}
                    </button>
                  );
                })()}
                <OverlayCloseBtn onClose={closeQueryOverlay} />
              </div>
            ) : null}
          </div>
          <button
            type="button"
            className="popup-scope-btn btn btn-secondary"
            title="検索対象フォルダを絞る"
            aria-label="検索対象フォルダを絞る"
            aria-expanded={folderPickerOpen}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={() => {
              if (folderPickerOpen) {
                setFolderPickerOpen(false);
              } else {
                void openFolderPicker();
              }
            }}
          >
            <IconFolder />
          </button>
          <button
            type="button"
            className={`popup-ext-btn${extFilterKeys.length ? " is-active" : ""} btn btn-text`}
            title="ファイル種別で絞る"
            aria-label="ファイル種別で絞る"
            aria-expanded={extPickerOpen}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={() => {
              if (extPickerOpen) {
                setExtPickerOpen(false);
              } else {
                openExtPicker();
              }
            }}
          >
            <IconFileType />
          </button>
          <button
            type="button"
            className={`popup-date-btn${dateAfter || dateBefore ? " is-active" : ""} btn btn-text`}
            title="時期で絞る"
            aria-label="時期で絞る"
            aria-expanded={datePickerOpen}
            onMouseDown={(e) => e.stopPropagation()}
            onClick={() => {
              if (datePickerOpen) {
                setDatePickerOpen(false);
              } else {
                openDatePicker();
              }
            }}
          >
            <IconCalendar />
          </button>
          {suggestOverlayVisible ? (
            <div
              className="popup-suggest"
              role="listbox"
              aria-label="検索候補"
            >
              <div className="popup-overlay-head">
                <span className="popup-overlay-head-label">候補</span>
                <OverlayCloseBtn onClose={closeQueryOverlay} />
              </div>
              <ul>
                {suggestions.map((s, i) => (
                  <li key={`${s.kind}:${s.term}`}>
                    <button
                      type="button"
                      role="option"
                      aria-selected={suggestHighlightActive && i === suggestIndex}
                      className={`${suggestHighlightActive && i === suggestIndex
                          ? "is-active"
                          : undefined} btn btn-text`}
                      onMouseEnter={() => setSuggestIndex(i)}
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => applySuggestion(s)}
                    >
                      {s.kind === "prefix" && s.displayPrefix ? (
                        <span className="suggest-term">
                          <span className="suggest-prefix">{s.displayPrefix}</span>
                          <span className="suggest-rest">{s.displayRest}</span>
                        </span>
                      ) : (
                        <span className="suggest-term">{s.term}</span>
                      )}
                      <span className="suggest-badges">
                        {s.fromHistory ? (
                          <span className="word-kind history">履歴</span>
                        ) : null}
                        {s.fromRegistered ? (
                          <span className="word-kind registered">登録</span>
                        ) : null}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
              <div className="popup-suggest-hint">
                {suggestOverlayHint(query, suggestHighlightActive)}
              </div>
            </div>
          ) : null}
          {folderPickerOpen ? (
            <div
              className="popup-folder-picker"
              role="listbox"
              aria-label="検索対象フォルダ"
            >
              <div className="popup-overlay-head">
                <span className="popup-overlay-head-label">フォルダ</span>
                <OverlayCloseBtn onClose={closeQueryOverlay} />
              </div>
              <input
                ref={scopeFilterRef}
                className="popup-folder-filter"
                value={scopeFilter}
                placeholder="フォルダ名で絞り込み…"
                spellCheck={false}
                onMouseDown={(e) => e.stopPropagation()}
                onChange={(e) => setScopeFilter(e.target.value)}
              />
              {remoteScopeAvailable ||
              filteredScopes.length > 0 ||
              filteredRecentScopes.length > 0 ? (
                <ul>
                  {remoteScopeAvailable ? (
                    <li>
                      <button
                        type="button" className="btn btn-secondary"
                        role="option"
                        title="別PCの共有ファイルだけ。このPCのファイルとメールは含みません。"
                        onClick={() => applyScope(REMOTE_ONLY_SCOPE, "リモート")}
                      >
                        <span className="scope-kind">リモート</span>
                        <span className="scope-label">リモート</span>
                      </button>
                    </li>
                  ) : null}
                  {filteredRecentScopes.map((s) => (
                    <li key={`recent:${s.path}`}>
                      <button
                        type="button"
                        role="option"
                        className="scope-recent btn btn-text"
                        title={isInternalIdPath(s.path) ? s.label : s.path}
                        onClick={() => applyScope(s.path, s.label)}
                      >
                        <span className="scope-kind">直近</span>
                        <span className="scope-label">{s.label}</span>
                      </button>
                    </li>
                  ))}
                  {filteredRecentScopes.length > 0 && filteredScopes.length > 0 ? (
                    <li className="scope-sep" aria-hidden="true" />
                  ) : null}
                  {filteredScopes.map((s) => (
                    <li key={s.path}>
                      <button
                        type="button"
                        role="option"
                        className={`${s.isRoot ? "scope-root" : "scope-sub"} btn btn-text`}
                        title={isInternalIdPath(s.path) ? s.label : s.path}
                        onClick={() => applyScope(s.path, s.label)}
                      >
                        {s.isRoot ? (
                          <span className="scope-kind">ルート</span>
                        ) : null}
                        <span className="scope-label">{s.label}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              ) : null}
              {filteredScopes.length === 0 && filteredRecentScopes.length === 0 ? (
                <div className="popup-word-empty">
                  {recentScopes.length === 0 && searchScopes.length === 0
                    ? query.trim()
                      ? "この検索語にヒットするフォルダがありません。"
                      : "検索対象フォルダがありません。設定からフォルダを追加してください。"
                    : "一致するフォルダがありません。"}
                </div>
              ) : null}
            </div>
          ) : null}
          {extPickerOpen ? (
            <div
              className="popup-ext-picker"
              role="listbox"
              aria-label="ファイル種別"
              aria-multiselectable="true"
            >
              <div className="popup-overlay-head">
                <span className="popup-overlay-head-label">ファイル種別</span>
                <OverlayCloseBtn onClose={closeQueryOverlay} />
              </div>
              <ul>
                {FILE_TYPE_OPTIONS.map((opt) => {
                  const selected = extFilterKeys.includes(opt.id);
                  return (
                    <li key={opt.id}>
                      <button
                        type="button"
                        role="option"
                        aria-selected={selected}
                        className={`${selected ? "is-selected" : undefined} btn btn-secondary`}
                        onClick={() => toggleExtFilterKey(opt.id)}
                      >
                        <span className="ext-check" aria-hidden="true">
                          {selected ? "✓" : ""}
                        </span>
                        <span className="ext-label">{opt.label}</span>
                      </button>
                    </li>
                  );
                })}
              </ul>
              {extFilterKeys.length > 0 ? (
                <div className="popup-ext-picker-actions">
                  <button
                    type="button"
                    className="popup-ext-clear-btn btn btn-text"
                    onClick={() => applyExtFilter([])}
                  >
                    種別フィルタを解除
                  </button>
                </div>
              ) : null}
            </div>
          ) : null}
          {datePickerOpen ? (
            <div className="popup-date-picker" role="dialog" aria-label="時期">
              <div className="popup-overlay-head">
                <span className="popup-overlay-head-label">時期</span>
                <OverlayCloseBtn onClose={closeQueryOverlay} />
              </div>
              <div className="popup-date-presets">
                {["1週間", "1か月", "3か月", "今年"].map((label) => (
                  <button
                    key={label}
                    type="button"
                    className={`${datePreset === label ? "is-selected" : undefined} btn btn-secondary`}
                    onClick={() => applyDatePreset(label)}
                  >
                    {label}
                  </button>
                ))}
              </div>
              <div className="popup-date-fields">
                <label>
                  <span>開始</span>
                  <input
                    type="date"
                    value={dateAfter ?? ""}
                    onMouseDown={(e) => e.stopPropagation()}
                    onChange={(e) => {
                      const v = e.target.value || null;
                      applyDateRange(v, dateBefore, null);
                    }}
                  />
                </label>
                <label>
                  <span>終了</span>
                  <input
                    type="date"
                    value={dateBefore ?? ""}
                    onMouseDown={(e) => e.stopPropagation()}
                    onChange={(e) => {
                      const v = e.target.value || null;
                      applyDateRange(dateAfter, v, null);
                    }}
                  />
                </label>
              </div>
              {dateAfter || dateBefore ? (
                <div className="popup-ext-picker-actions">
                  <button
                    type="button"
                    className="popup-ext-clear-btn btn btn-text"
                    onClick={() => applyDateRange(null, null, null)}
                  >
                    時期を解除
                  </button>
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
        {scopePath || extFilterKeys.length > 0 || dateAfter || dateBefore ? (
          <div className="popup-scope-chip-row">
            {scopePath ? (
              <span
                className="popup-scope-chip"
                title={
                  isInternalIdPath(scopePath)
                    ? folderFilterLabel(scopePath, scopeLabel)
                    : scopePath
                }
              >
                <span className="popup-scope-chip-at">フォルダ:</span>
                <span className="popup-scope-chip-text">
                  {truncateChipLabel(folderFilterLabel(scopePath, scopeLabel))}
                </span>
                <button
                  type="button"
                  className="popup-scope-chip-clear btn btn-secondary"
                  title="フォルダ絞り込みを解除"
                  aria-label="フォルダ絞り込みを解除"
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={() => applyScope(null, null)}
                >
                  ×
                </button>
              </span>
            ) : null}
            {extFilterKeys.length > 0 ? (
              <span
                className="popup-scope-chip popup-ext-chip"
                title={extFilterChipLabel(extFilterKeys)}
              >
                <span className="popup-scope-chip-at">種類:</span>
                <span className="popup-scope-chip-text">
                  {truncateChipLabel(extFilterShortLabel(extFilterKeys))}
                </span>
                <button
                  type="button"
                  className="popup-scope-chip-clear btn btn-secondary"
                  title="種別絞り込みを解除"
                  aria-label="種別絞り込みを解除"
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={() => applyExtFilter([])}
                >
                  ×
                </button>
              </span>
            ) : null}
            {dateAfter || dateBefore ? (
              <span
                className="popup-scope-chip popup-date-chip"
                title={dateChipLabel(dateAfter, dateBefore, datePreset)}
              >
                <span className="popup-scope-chip-at">時期:</span>
                <span className="popup-scope-chip-text">
                  {truncateChipLabel(
                    dateChipLabel(dateAfter, dateBefore, datePreset),
                  )}
                </span>
                <button
                  type="button"
                  className="popup-scope-chip-clear btn btn-secondary"
                  title="時期絞り込みを解除"
                  aria-label="時期絞り込みを解除"
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={() => applyDateRange(null, null, null)}
                >
                  ×
                </button>
              </span>
            ) : null}
          </div>
        ) : null}
      </header>

      {related.length > 0 ? (
        <div className="related-cal">
          <button
            type="button"
            className="related-cal-toggle btn btn-secondary"
            onClick={() => setRelatedOpen((v) => !v)}
          >
            {relatedOpen ? "▼" : "▶"} 関連する予定 {related.length}件
          </button>
          {relatedOpen ? (
            <ul className="related-cal-list">
              {related.map((ev, i) => (
                <li key={`${ev.start}-${ev.subject}-${i}`}>
                  <button
                    type="button"
                    className="related-cal-row btn btn-secondary"
                    onClick={() => setRelatedRow(relatedRow === i ? null : i)}
                  >
                    <span>
                      {ev.allDay ? `${ev.start} 終日` : ev.end ? `${ev.start}–${ev.end}` : ev.start}
                    </span>
                    <span>{ev.subject || "(件名なし)"}</span>
                    {ev.location ? <span>{ev.location}</span> : null}
                  </button>
                  {relatedRow === i && !ev.private ? (
                    <div className="related-cal-detail">
                      {ev.organizer ? <div>主催 {ev.organizer}</div> : null}
                      {ev.attendees ? <div>{ev.attendees}</div> : null}
                      {ev.categories ? <div>{ev.categories}</div> : null}
                      {ev.calendarName ? <div>{ev.calendarName}</div> : null}
                      {ev.body ? <div>{ev.body}</div> : null}
                    </div>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
      <ul
        className={suggestOverlayVisible ? "hit-list is-behind-overlay" : "hit-list"}
        ref={listRef}
      >
          {hits.length === 0 ? (
            <li className="empty">
              {searching
                ? "検索中…"
                : query.trim()
                  ? "結果がありません。"
                  : "検索文字列を入力するか、文書上で選択してショートカットを押してください。語をドラッグすると隣接にできます。"}
            </li>
          ) : (
            (() => {
              const maxScore = Math.max(...hits.map((h) => h.score), 0);
              return hits.map((hit, i) => {
                const level = scoreLevel(hit.score, maxScore);
                const mailHit = isOutlookHit(hit);
                const chatworkHit = isChatworkHit(hit);
                const nestParagraphs =
                  (hit.paragraphs?.length ?? 0) > 0 &&
                  !(mailHit && (hit.paragraphs?.length ?? 0) <= 1);
                const location = hitLocation(hit, folderRoots);
                const dateLabel = shotSeed?.dates[hit.path] || hitDateLabel(hit);
                const threadNote =
                  mailHit && (hit.matchCount ?? 0) > 1
                    ? `スレッド ${hit.matchCount} 通`
                    : "";
                const showCrumb = Boolean(location.text || threadNote);
                return (
                  <li
                    key={`${hit.source}-${hit.id}`}
                    className={
                      i === index && !suggestOverlayVisible ? "hit active" : "hit"
                    }
                    onMouseEnter={() => setIndex(i)}
                    onDoubleClick={() => void openSelected()}
                  >
                    <div className="hit-main">
                      <div className="hit-meta">
                        {hit.source === "remote" ? (
                          <span className="hit-type" title="リモート">
                            リモート
                          </span>
                        ) : null}
                        <span className="hit-type">{hitTypeLabel(hit)}</span>
                        {dateLabel ? (
                          <span className="hit-date">{dateLabel}</span>
                        ) : null}
                        <div
                          className="hit-score"
                          aria-label={`関連度 ${level}/5`}
                          title={`関連度 ${level}/5`}
                        >
                          <span className="hit-score-label">関連度</span>
                          <span className="hit-score-bar" aria-hidden="true">
                            <span style={{ width: `${(level / 5) * 100}%` }} />
                          </span>
                        </div>
                      </div>
                      <div
                        className="hit-title"
                        title={
                          showCrumb ? undefined : location.title || undefined
                        }
                      >
                        {highlight(hit.title, query, hit.highlightTerms)}
                      </div>
                      {showCrumb ? (
                        <div
                          className="hit-crumb"
                          title={location.title || undefined}
                        >
                          <span className="hit-crumb-icon" aria-hidden="true">
                            <IconFolder />
                          </span>
                          <span className="hit-crumb-text">
                            {[location.text, threadNote].filter(Boolean).join(" · ")}
                          </span>
                        </div>
                      ) : null}
                      {mailHit ? (
                        <ul className="hit-paragraphs">
                          <HitUnitCard
                            label=""
                            snippet={hit.snippet}
                            query={query}
                            highlightTerms={hit.highlightTerms}
                            previewTitle="このメールをプレビュー"
                            onPreview={() => {
                              setIndex(i);
                              void openHitPreview(hit);
                            }}
                            onKeep={(id) => {
                              void keepParagraph(
                                {
                                  paragraphId: hit.id,
                                  label: hit.unitLabel || "メール",
                                  page: hit.page,
                                  snippet: hit.snippet,
                                  body: hit.previewText,
                                  fileHit: hit,
                                },
                                id,
                              );
                            }}
                            onChat={(id) => {
                              void sendHitToChat(
                                {
                                  paragraphId: hit.id,
                                  path: hit.path,
                                  title: hit.title,
                                  previewText: hit.previewText,
                                  snippet: hit.snippet,
                                },
                                id,
                              );
                            }}
                          />
                        </ul>
                      ) : nestParagraphs ? (
                        <ul className="hit-paragraphs">
                          {(expandedParas[hit.path] ?? hit.paragraphs).map(
                            (p) => (
                              <HitUnitCard
                                key={p.id}
                                label={p.label || "段落"}
                                snippet={p.snippet}
                                query={query}
                                highlightTerms={hit.highlightTerms}
                                previewTitle="この段落をプレビュー"
                                onPreview={() => {
                                  setIndex(i);
                                  void openHitPreview(hit, p.id);
                                }}
                                onKeep={(id) => {
                                  void keepParagraph(
                                    {
                                      paragraphId: p.id,
                                      label: p.label,
                                      page: p.page,
                                      snippet: p.snippet,
                                      fileHit: hit,
                                    },
                                    id,
                                  );
                                }}
                                onChat={(id) => {
                                  void sendHitToChat(
                                    {
                                      paragraphId: p.id,
                                      path: hit.path,
                                      title: hit.title,
                                      snippet: p.snippet,
                                    },
                                    id,
                                  );
                                }}
                              />
                            ),
                          )}
                          {!expandedParas[hit.path] &&
                          (hit.matchCount ?? 0) >
                            (hit.paragraphs?.length ?? 0) ? (
                            <li className="hit-paragraph-more">
                              <button
                                type="button"
                                className="hit-paragraph-more-btn btn btn-text"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void expandHitParagraphs(hit);
                                }}
                              >
                                さらに表示（他{" "}
                                {(hit.matchCount ?? 0) -
                                  (hit.paragraphs?.length ?? 0)}{" "}
                                件）
                              </button>
                            </li>
                          ) : null}
                        </ul>
                      ) : (
                        <div className="hit-snippet">
                          {highlight(hit.snippet, query, hit.highlightTerms)}
                        </div>
                      )}
                      {!mailHit && hit.matchCount && hit.matchCount > 1 ? (
                        <div className="hit-match-count">マッチ {hit.matchCount} 段落</div>
                      ) : null}
                    </div>
                    <div className="hit-actions">
                      <button
                        type="button"
                        className="hit-action-btn btn btn-secondary"
                        title="プレビュー (Ctrl+Enter)"
                        aria-label="プレビュー"
                        onClick={(e) => {
                          e.stopPropagation();
                          setIndex(i);
                          void openHitPreview(hit);
                        }}
                      >
                        <IconPreview />
                      </button>
                      {isStatuteHit(hit) ? null : (
                      <button
                        type="button"
                        className="hit-action-btn btn btn-secondary"
                        title={
                          chatworkHit
                            ? "Chatworkで開く (Enter)"
                            : mailHit
                              ? "メールを開く (Enter)"
                              : "ファイルを開く (Enter)"
                        }
                        aria-label={
                          chatworkHit
                            ? "Chatworkで開く"
                            : mailHit
                              ? "メールを開く"
                              : "ファイルを開く"
                        }
                        onClick={(e) => {
                          e.stopPropagation();
                          void openSelected(hit.path);
                        }}
                      >
                        <IconOpenFile />
                      </button>
                      )}
                      {!mailHit && !chatworkHit && !isStatuteHit(hit) ? (
                        <button
                          type="button"
                          className="hit-action-btn hit-action-secondary btn btn-secondary"
                          title="フォルダを開く (Shift+Enter)"
                          aria-label="フォルダを開く"
                          onClick={(e) => {
                            e.stopPropagation();
                            void openFolder(hit.path);
                          }}
                        >
                          <IconFolder />
                        </button>
                      ) : null}
                      {isStatuteHit(hit) ? null : (
                      <button
                        type="button"
                        className="hit-action-btn hit-action-secondary btn btn-secondary"
                        title="このフォルダ内で再検索"
                        aria-label="このフォルダ内で再検索"
                        onClick={(e) => {
                          e.stopPropagation();
                          rescopeToHitFolder(hit);
                        }}
                      >
                        <IconRescope />
                      </button>
                      )}
                    </div>
                  </li>
                );
              });
            })()
          )}
        </ul>

      {actionError ? (
        <div className="popup-error">
          <span>{actionError}</span>
          {actionError.includes("場所が変わった") ? (
            <button
              type="button"
              className="popup-error-action btn btn-secondary"
              onClick={() => void openSettings()}
            >
              設定を開く
            </button>
          ) : null}
        </div>
      ) : null}

      <footer className="popup-footer">
        <span className="popup-selection-name">
          {currentHit && !suggestOverlayVisible
            ? `選択中: ${selectedHitLabel(currentHit)}`
            : ""}
        </span>
        <div className="popup-footer-hints">
          <span>↑↓ 選択</span>
          <button
            type="button"
            className="popup-footer-action btn btn-text"
            title={
              currentIsChatwork
                ? "Chatworkで開く (Enter)"
                : currentIsMail
                  ? "メールを開く (Enter)"
                  : "ファイルを開く (Enter)"
            }
            onClick={() => void openSelected()}
          >
            Enter 開く
          </button>
          {!currentSkipFolder ? (
            <button
              type="button"
              className="popup-footer-action btn btn-text"
              title="フォルダを開く (Shift+Enter)"
              onClick={() => void openFolder()}
            >
              Shift+Enter フォルダ
            </button>
          ) : null}
          <button
            type="button"
            className="popup-footer-action btn btn-text"
            title="プレビュー (Ctrl+Enter)"
            onClick={() => {
              const hit = hits[index];
              if (hit) openHitPreview(hit);
            }}
          >
            Ctrl+Enter プレビュー
          </button>
          <button
            type="button"
            className="popup-footer-action btn btn-text"
            title="閉じる (Esc)"
            onClick={() => void hidePopup()}
          >
            Esc 閉じる
          </button>
        </div>
        <OcrProgressHint />
        <div className="popup-footer-windows">
          <button
            type="button"
            className="popup-settings-btn chat-nav-link btn btn-text"
            title="チャット"
            aria-label={chatUnreadAriaLabel(chatUnreadCount)}
            onClick={() => void openChat()}
          >
            <IconChat />
            {chatUnreadBadge ? <span className="nav-pending-badge">{chatUnreadBadge}</span> : null}
          </button>
          <button
            type="button"
            className="popup-settings-btn btn btn-secondary"
            title="ノート"
            aria-label="ノート"
            onClick={() => void openNotes()}
          >
            <IconNotes />
          </button>
          <button
            type="button"
            className="popup-settings-btn btn btn-secondary"
            title="行動予定"
            aria-label={pendingAriaLabel(pendingCount)}
            onClick={() => void openRoutines()}
          >
            <IconRoutines />
            {pendingBadge ? <span className="nav-pending-badge">{pendingBadge}</span> : null}
          </button>
          <button
            type="button"
            className="popup-settings-btn btn btn-secondary"
            title="設定"
            aria-label="設定"
            onClick={() => void openSettings()}
          >
            <IconSettings />
          </button>
        </div>
      </footer>
    </div>
  );
}
