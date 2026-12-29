import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { emit, listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import ChatDestPicker, { attachToChat } from "../chat/ChatDestPicker";
import NoteDestPicker, { keepToNote } from "../notes/NoteDestPicker";
import { formatExportBody } from "../notes/exportNoteText";
import { htmlPreviewTokenSrc } from "../chat/htmlPreviewPolicy";
import { PreviewBody } from "./PreviewBody";
import { OfficeLayout } from "./OfficeLayout";
import {
  fileExt,
  isIndexedHtmlPath,
  officeAppLabel,
  officePreviewHasBody,
  sheetIndexForUnit,
  type OfficePreview,
} from "./officePreview";
import {
  fileBaseName,
  formatMailDateYmd,
  formatMailFolderMeta,
  formatMailScopeLabel,
  isChatworkHit,
  isOutlookHit,
  isStatutePath,
  outlookOpenPath,
  parentDir,
  scopeChipLabel,
} from "./hitMeta";
import {
  applyPreviewHighlights,
  clearPreviewHighlights,
  collectPreviewHighlightTerms,
  findFormattedContentOffset,
  isJsonPath,
  isMarkdownPath,
  markdownPreviewKind,
  scrollToTextOffset,
} from "./markdownPreview";
import { PdfPages } from "./PdfPages";
import { formatLegalMdHtml } from "../notes/legalMdFormat";
import { PreviewBodyBoundary } from "./PreviewBodyBoundary";
import { handlePreviewLinkClick } from "./previewLinks";
import {
  IconChat,
  IconClose,
  IconFolder,
  IconKeep,
  IconOpenFile,
  IconRescope,
  IconSave,
} from "./previewIcons";
import { useConfirm } from "../../components/ConfirmDialog";
import { isInteractiveTarget } from "../../components/isInteractiveTarget";
import type { PreviewFileResult, PreviewTarget, SearchHit } from "./types";
import "./preview.css";

const KEEP_TOAST_MS = 2200;

const REMOTE_PREVIEW_UNSUPPORTED =
  "REMOTE_PREVIEW_UNSUPPORTED:ホストを更新するとファイル全体のプレビューが使えます";
const REMOTE_PREVIEW_FAILED = "REMOTE_PREVIEW_FAILED:";

function remotePreviewFallbackNote(err: unknown): string {
  const msg =
    err instanceof Error ? err.message : typeof err === "string" ? err : String(err);
  if (msg.startsWith(REMOTE_PREVIEW_UNSUPPORTED)) {
    return "ホストを更新するとファイル全体のプレビューが使えます（現在は検索抜粋のみ）";
  }
  if (msg.startsWith(REMOTE_PREVIEW_FAILED)) {
    return "リモートプレビューの読み込みに失敗しました（検索抜粋を表示）";
  }
  return "リモートプレビューを表示できませんでした（検索抜粋を表示）";
}

function applyPreviewFileResult(
  file: PreviewFileResult,
  seed: SearchHit,
  target: PreviewTarget,
  options?: { substituteSeedWhenEmpty?: boolean },
): PreviewFileResult {
  const substituteSeed = options?.substituteSeedWhenEmpty !== false;
  const units = file.units.length
    ? file.units
    : substituteSeed && seed.previewText
      ? [seed]
      : [];
  if (!units.length) {
    return { units: [], excerpt: false, matchIds: [] };
  }
  const present = new Set(units.map((u) => u.id));
  const rawIds = file.matchIds.length
    ? file.matchIds
    : target.paragraphId
      ? [target.paragraphId]
      : [units[0]!.id];
  const inUnits = rawIds.filter((id) => present.has(id));
  const matchIds = inUnits.length ? inUnits : units[0] ? [units[0].id] : [];
  return { ...file, units, matchIds };
}

function MarkdownPage({ text }: { text: string }) {
  const html = useMemo(() => formatLegalMdHtml(text), [text]);
  return (
    <div className="office-doc">
      <article className="office-page preview-md-page">
        <div
          className="preview-body preview-body--markdown md-body md-body--hierarchy"
          data-markdown-page=""
          dangerouslySetInnerHTML={{ __html: html }}
          onClick={handlePreviewLinkClick}
          onAuxClick={handlePreviewLinkClick}
        />
      </article>
    </div>
  );
}

type LlmImageGroupPage = {
  id: string;
  path: string;
  title: string;
  paragraphId?: string;
  body: string;
  ocrStatus?: string;
};

type LlmImageSourceGroup = {
  title: string;
  path: string;
  pages: LlmImageGroupPage[];
  canSave: boolean;
};

type LlmSaveTranscript = {
  path: string;
  existed: boolean;
  written: boolean;
};

type ImagePageView = {
  id: string;
  pageNo: number | null;
  body: string;
  url: string | null;
  imageError: boolean;
};

function pdfPageNo(paragraphId: string | undefined): number | null {
  const m = /^(?:pdf-page:)(\d+)$/.exec((paragraphId ?? "").trim());
  if (!m) return null;
  const n = Number(m[1]);
  return Number.isFinite(n) ? n : null;
}

function destMenuOpen(root: ParentNode): boolean {
  return Boolean(root.querySelector('[aria-expanded="true"]'));
}

function previewNavIds(file: PreviewFileResult | null): string[] {
  if (!file) return [];
  const present = new Set(file.units.map((u) => u.id));
  const ids = file.matchIds.filter((id) => present.has(id));
  if (ids.length) return ids;
  return file.units[0] ? [file.units[0].id] : [];
}

function seedHitFromTarget(target: PreviewTarget): SearchHit {
  return {
    id: target.paragraphId || target.path,
    title: target.title || fileBaseName(target.path),
    snippet: "",
    path: target.path,
    score: 0,
    source: target.source || "",
    previewText: target.fallbackBody || "",
    highlightTerms: target.highlightTerms,
    docKind: target.source === "outlook" ? "email" : undefined,
  };
}

/** File attached in chat (no paragraph id): show extract body, not the index. */
function usesChatAttachedBody(target: PreviewTarget): boolean {
  if (target.origin !== "chat") return false;
  if (!(target.fallbackBody ?? "").trim()) return false;
  return !(target.paragraphId ?? "").trim();
}

type SettingsData = { fontSize: number };

export default function PreviewView({
  target,
  embedded = false,
  onClose,
}: {
  target: PreviewTarget | null;
  /** Chat's right pane. Leaves the window title alone and closes locally. */
  embedded?: boolean;
  onClose?: () => void;
}) {
  const [preview, setPreview] = useState<SearchHit | null>(null);
  const [previewFile, setPreviewFile] = useState<PreviewFileResult | null>(
    null,
  );
  const [previewUnitId, setPreviewUnitId] = useState<string | null>(null);
  const [matchNavIndex, setMatchNavIndex] = useState(0);
  const [loading, setLoading] = useState(false);
  const [actionError, setActionError] = useState("");
  const [keepNotice, setKeepNotice] = useState("");
  const { confirm, confirmDialog } = useConfirm();
  const [fontSize, setFontSize] = useState(14);
  const [imageUrl, setImageUrl] = useState<string | null>(null);
  const [imagePages, setImagePages] = useState<ImagePageView[]>([]);
  const [canSaveTranscript, setCanSaveTranscript] = useState(false);
  const [office, setOffice] = useState<OfficePreview | null>(null);
  const [officePhase, setOfficePhase] = useState<
    "off" | "loading" | "ready" | "fallback"
  >("off");
  const [htmlToken, setHtmlToken] = useState<string | null>(null);
  const [htmlPhase, setHtmlPhase] = useState<
    "off" | "loading" | "ready" | "fallback"
  >("off");
  const [layoutNotice, setLayoutNotice] = useState<string | null>(null);
  const [textMode, setTextMode] = useState(false);
  const [sheetPick, setSheetPick] = useState<number | null>(null);
  const [mdText, setMdText] = useState<string | null>(null);
  const [mdKind, setMdKind] = useState<"off" | "page" | "chunks" | "pending">(
    "off",
  );
  const [pdfMode, setPdfMode] = useState<"auto" | "text" | "image">("auto");
  const pdfModeRef = useRef(pdfMode);
  pdfModeRef.current = pdfMode;
  const [pdfError, setPdfError] = useState("");
  const [ocrMarks, setOcrMarks] = useState<
    { page: number; aiCorrected: boolean; skipReason: string; status: string }[]
  >([]);
  const [pdfScrollNonce, setPdfScrollNonce] = useState(0);
  const [pdfImagePhase, setPdfImagePhase] = useState<"idle" | "ready">("idle");
  const [remotePreviewMode, setRemotePreviewMode] = useState<
    "idle" | "pending" | "full" | "fallback"
  >("idle");
  const [remotePreviewNote, setRemotePreviewNote] = useState("");
  const [pdfPhaseTarget, setPdfPhaseTarget] = useState(target);
  if (pdfPhaseTarget !== target) {
    setPdfPhaseTarget(target);
    setPdfImagePhase("idle");
  }
  useEffect(() => {
    const path = target?.path?.trim() ?? "";
    if (!path) {
      setOcrMarks([]);
      return;
    }
    let cancelled = false;
    const load = () => {
      void invoke<
        { page: number; aiCorrected: boolean; skipReason: string; status: string }[]
      >("ocr_page_marks", { path })
        .then((marks) => {
          if (cancelled) return;
          const next = Array.isArray(marks) ? marks : [];
          setOcrMarks((prev) => (prev.length === 0 && next.length === 0 ? prev : next));
        })
        .catch(() => {
          if (!cancelled) setOcrMarks([]);
        });
    };
    load();
    let unlistenProgress: (() => void) | undefined;
    let unlistenFinished: (() => void) | undefined;
    void listen<{ path?: string }>("ocr-progress", (event) => {
      if (cancelled) return;
      const eventPath = event.payload?.path ?? "";
      if (eventPath && eventPath !== path) return;
      load();
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenProgress = fn;
    });
    void listen<{ path?: string }>("ocr-file-finished", (event) => {
      if (cancelled) return;
      if ((event.payload?.path ?? "") !== path) return;
      load();
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenFinished = fn;
    });
    return () => {
      cancelled = true;
      unlistenProgress?.();
      unlistenFinished?.();
    };
  }, [target?.path]);
  const previewScrollRef = useRef<HTMLDivElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const layoutSeq = useRef(0);
  const mdSeq = useRef(0);
  const preferLayout = useRef(false);
  const previewSeq = useRef(0);
  const keepTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    void invoke<SettingsData>("get_settings")
      .then((s) => {
        if (typeof s.fontSize === "number" && s.fontSize > 0) {
          setFontSize(s.fontSize);
        }
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!target) {
      previewSeq.current += 1;
      setPreview(null);
      setPreviewFile(null);
      setPreviewUnitId(null);
      setMatchNavIndex(0);
      setLoading(false);
      setActionError("");
      setImageUrl(null);
      setImagePages([]);
      setCanSaveTranscript(false);
      return;
    }
    setPdfScrollNonce((n) => n + 1);
    const seq = ++previewSeq.current;
    const seed = seedHitFromTarget(target);
    setPreview(seed);
    setPreviewFile(null);
    setPreviewUnitId(target.paragraphId || seed.id);
    setMatchNavIndex(0);
    setActionError("");
    setImageUrl(null);
    setImagePages([]);
    setCanSaveTranscript(false);
    setRemotePreviewMode("idle");
    setRemotePreviewNote("");
    if ((target.kind ?? "").toLowerCase() === "image") {
      setPreviewFile({
        units: [seed],
        excerpt: false,
        matchIds: [seed.id],
      });
      const sourceId = (target.sourceId ?? "").trim();
      if (!sourceId) {
        setLoading(false);
        return;
      }
      setLoading(true);
      void (async () => {
        try {
          const group = await invoke<LlmImageSourceGroup>(
            "llm_image_source_group",
            { id: sourceId },
          );
          if (seq !== previewSeq.current) return;
          const pages = group.pages ?? [];
          const first = pages[0];
          const title = group.title || seed.title;
          const path = group.path || seed.path;
          setCanSaveTranscript(!!group.canSave);
          setPreview({
            ...seed,
            title,
            path,
            previewText: first?.body || seed.previewText,
            id: first?.paragraphId || first?.id || seed.id,
          });
          setPreviewUnitId(first?.paragraphId || first?.id || seed.id);
          setPreviewFile({
            units: pages.map((p) => ({
              ...seed,
              id: p.paragraphId || p.id,
              title,
              path,
              previewText: p.body,
              snippet: "",
              unitLabel:
                pages.length > 1 && pdfPageNo(p.paragraphId) != null
                  ? `${pdfPageNo(p.paragraphId)}ページ目`
                  : "",
            })),
            excerpt: false,
            matchIds: pages.map((p) => p.paragraphId || p.id),
          });
          setImagePages(
            pages.map((p) => ({
              id: p.id,
              pageNo: pdfPageNo(p.paragraphId),
              body: p.body ?? "",
              url: null,
              imageError: false,
            })),
          );
          for (const p of pages) {
            if (seq !== previewSeq.current) return;
            try {
              const img = await invoke<{ mime: string; dataUrl: string }>(
                "llm_source_image",
                { id: p.id },
              );
              if (seq !== previewSeq.current) return;
              setImagePages((prev) =>
                prev.map((row) =>
                  row.id === p.id ? { ...row, url: img.dataUrl } : row,
                ),
              );
            } catch {
              if (seq !== previewSeq.current) return;
              setImagePages((prev) =>
                prev.map((row) =>
                  row.id === p.id ? { ...row, imageError: true } : row,
                ),
              );
            }
          }
          if (seq !== previewSeq.current) return;
          setLoading(false);
        } catch (e) {
          if (seq !== previewSeq.current) return;
          setActionError(String(e));
          setLoading(false);
        }
      })();
      return;
    }
    const isRemote = (target.source || "").toLowerCase() === "remote";
    if (usesChatAttachedBody(target)) {
      setPreviewFile({
        units: [seed],
        excerpt: false,
        matchIds: [seed.id],
      });
      setLoading(false);
      return;
    }
    if (isRemote && (seed.previewText ?? "").trim()) {
      setRemotePreviewMode("pending");
      setPreviewFile({
        units: [seed],
        excerpt: false,
        matchIds: [seed.id],
      });
      setLoading(false);
    } else {
      setLoading(true);
    }
    void invoke<PreviewFileResult>("preview_file", {
      query: (target.query ?? "").trim(),
      path: target.path,
      source: isRemote ? "remote" : null,
    })
      .then((file) => {
        if (seq !== previewSeq.current) return;
        if (!file || !Array.isArray(file.units)) {
          if (isRemote && seed.previewText) {
            setRemotePreviewMode("fallback");
            setRemotePreviewNote(
              "リモートプレビューを取得できませんでした（検索抜粋を表示）",
            );
            setPreviewFile({
              units: [seed],
              excerpt: false,
              matchIds: [seed.id],
            });
          } else if (seed.previewText) {
            setPreviewFile({
              units: [seed],
              excerpt: false,
              matchIds: [seed.id],
            });
          } else {
            setPreviewFile({ units: [], excerpt: false, matchIds: [] });
          }
          setLoading(false);
          return;
        }
        if (isRemote && file.units.length === 0) {
          if (seed.previewText) {
            setRemotePreviewMode("fallback");
            setRemotePreviewNote(
              "リモートプレビューを取得できませんでした（検索抜粋を表示）",
            );
            setPreviewFile({
              units: [seed],
              excerpt: false,
              matchIds: [seed.id],
            });
          } else {
            setPreviewFile({ units: [], excerpt: false, matchIds: [] });
          }
          setLoading(false);
          return;
        }
        const merged = applyPreviewFileResult(file, seed, target, {
          substituteSeedWhenEmpty: !isRemote,
        });
        if (!merged.units.length) {
          if (isRemote && seed.previewText) {
            setRemotePreviewMode("fallback");
            setRemotePreviewNote(
              "リモートプレビューを取得できませんでした（検索抜粋を表示）",
            );
            setPreviewFile({
              units: [seed],
              excerpt: false,
              matchIds: [seed.id],
            });
          } else {
            setPreviewFile({ units: [], excerpt: false, matchIds: [] });
          }
          setLoading(false);
          return;
        }
        if (isRemote) {
          setRemotePreviewMode("full");
          setRemotePreviewNote("");
        }
        setPreviewFile(merged);
        const want = target.paragraphId || seed.id;
        const unit =
          merged.units.find((u) => u.id === want) ?? merged.units[0];
        if (unit) {
          const found = merged.matchIds.findIndex((id) => id === unit.id);
          setMatchNavIndex(found >= 0 ? found : 0);
          setPreviewUnitId(unit.id);
          setPreview(unit);
        }
        setLoading(false);
      })
      .catch((e) => {
        if (seq !== previewSeq.current) return;
        if (isRemote && seed.previewText) {
          setRemotePreviewMode("fallback");
          setRemotePreviewNote(remotePreviewFallbackNote(e));
          setPreviewFile({
            units: [seed],
            excerpt: false,
            matchIds: [seed.id],
          });
        } else if (seed.previewText) {
          setPreviewFile({
            units: [seed],
            excerpt: false,
            matchIds: [seed.id],
          });
        } else {
          setActionError(String(e));
          setPreviewFile({ units: [], excerpt: false, matchIds: [] });
        }
        setLoading(false);
      });
  }, [target]);

  useEffect(() => {
    const path = target?.path ?? "";
    const remote = (target?.source || "").toLowerCase() === "remote";
    const seq = ++layoutSeq.current;
    setTextMode(false);
    setSheetPick(null);
    preferLayout.current = false;
    setPdfMode("auto");
    setPdfError("");
    if (!path || remote) {
      setOffice(null);
      setOfficePhase("off");
      setHtmlToken(null);
      setHtmlPhase("off");
      setLayoutNotice(null);
      return;
    }
    const word = officeAppLabel(path);
    if (word) {
      setHtmlToken(null);
      setHtmlPhase("off");
      setOffice(null);
      setLayoutNotice(null);
      setOfficePhase("loading");
      void invoke<OfficePreview>("office_layout_preview", { path })
        .then((doc) => {
          if (seq !== layoutSeq.current) return;
          setLayoutNotice(doc?.notice ?? null);
          if (!officePreviewHasBody(doc)) {
            setOffice(null);
            setOfficePhase("fallback");
            return;
          }
          setOffice(doc);
          setOfficePhase("ready");
        })
        .catch(() => {
          if (seq !== layoutSeq.current) return;
          setOffice(null);
          setLayoutNotice(null);
          setOfficePhase("fallback");
        });
      return;
    }
    if (isIndexedHtmlPath(path)) {
      setOffice(null);
      setOfficePhase("off");
      setLayoutNotice(null);
      setHtmlToken(null);
      setHtmlPhase("loading");
      void invoke<{ token: string }>("register_indexed_html_preview", { path })
        .then((ticket) => {
          if (seq !== layoutSeq.current) return;
          const token = ticket?.token?.trim() ?? "";
          if (!token) {
            setHtmlPhase("fallback");
            return;
          }
          setHtmlToken(token);
          setHtmlPhase("ready");
        })
        .catch(() => {
          if (seq !== layoutSeq.current) return;
          setHtmlToken(null);
          setHtmlPhase("fallback");
        });
      return;
    }
    setOffice(null);
    setOfficePhase("off");
    setHtmlToken(null);
    setHtmlPhase("off");
    setLayoutNotice(null);
  }, [target]);

  useEffect(() => {
    const path = target?.path ?? "";
    const remote = (target?.source || "").toLowerCase() === "remote";
    const seq = ++mdSeq.current;
    if (!path || remote || !isMarkdownPath(path)) {
      setMdText(null);
      setMdKind("off");
      return;
    }
    setMdText(null);
    setMdKind("pending");
    void invoke<{ text: string; tooLarge: boolean }>("read_indexed_markdown", {
      path,
    })
      .then((doc) => {
        if (seq !== mdSeq.current) return;
        if (!doc || typeof doc.text !== "string") {
          setMdText(null);
          setMdKind("chunks");
          return;
        }
        const text =
          doc.text.charCodeAt(0) === 0xfeff ? doc.text.slice(1) : doc.text;
        const kind =
          text.length > 1_000_000
            ? "chunks"
            : markdownPreviewKind(false, { tooLarge: doc.tooLarge });
        setMdText(kind === "page" ? text : null);
        setMdKind(kind);
      })
      .catch(() => {
        if (seq !== mdSeq.current) return;
        setMdText(null);
        setMdKind("chunks");
      });
  }, [target]);

  useEffect(() => {
    if (embedded || !preview) return;
    const title =
      preview.title.trim() || fileBaseName(preview.path) || "プレビュー";
    void getCurrentWindow().setTitle(title).catch(() => {});
  }, [embedded, preview]);

  const query = (target?.query ?? "").trim();

  const previewHighlightTerms = useMemo(() => {
    if (!preview) return [];
    const extra = [
      ...(target?.highlightTerms ?? []),
      ...(preview.highlightTerms ?? []),
      ...((previewFile?.units ?? []).flatMap((u) => u.highlightTerms ?? [])),
    ];
    return collectPreviewHighlightTerms(query, extra);
  }, [preview, previewFile, query, target?.highlightTerms]);

  useLayoutEffect(() => {
    if (!preview) {
      clearPreviewHighlights();
      return;
    }
    const root = previewScrollRef.current;
    if (!root) {
      clearPreviewHighlights();
      return;
    }
    const els = Array.from(
      root.querySelectorAll<HTMLElement>(".preview-body"),
    );
    applyPreviewHighlights(els, previewHighlightTerms);
    return () => clearPreviewHighlights();
  }, [preview, previewFile, previewHighlightTerms, mdKind, mdText]);

  const scrollToMatch = useCallback(
    (unitId: string) => {
      const root = previewScrollRef.current;
      if (!root) return;
      const page = root.querySelector<HTMLElement>("[data-markdown-page]");
      if (page) {
        const unit = previewFile?.units.find((u) => u.id === unitId);
        const offset = findFormattedContentOffset(
          page.textContent ?? "",
          unit?.previewText ?? "",
          unit?.snippet ?? "",
        );
        if (offset >= 0 && scrollToTextOffset(page, offset)) return;
      }
      const el = Array.from(
        root.querySelectorAll<HTMLElement>("[data-preview-unit]"),
      ).find((node) => node.dataset.previewUnit === unitId);
      if (el) {
        el.scrollIntoView?.({ block: "center", inline: "nearest" });
        return;
      }
      const mark = root.querySelector<HTMLElement>("mark");
      mark?.scrollIntoView?.({ block: "center", inline: "nearest" });
    },
    [previewFile],
  );

  const hitSheet = office && preview ? sheetIndexForUnit(office, preview) : 0;
  const sheetIndex = sheetPick ?? hitSheet;

  useLayoutEffect(() => {
    if (!preview || !previewFile || !previewUnitId) return;
    // preview_file often finishes while the office layout is still loading.
    // Scrolling then finds nothing, so wait until the layout is on screen.
    if (
      officePhase === "loading" ||
      htmlPhase === "loading" ||
      mdKind === "pending"
    ) {
      return;
    }
    scrollToMatch(previewUnitId);
  }, [
    preview,
    previewFile,
    previewUnitId,
    scrollToMatch,
    officePhase,
    office,
    textMode,
    sheetIndex,
    htmlPhase,
    mdKind,
    mdText,
    pdfMode,
  ]);

  const stepMatch = useCallback(
    (delta: number) => {
      const ids = previewNavIds(previewFile);
      if (ids.length === 0) return;
      // The HTML frame is another origin, so the hit is shown in the text view.
      if (htmlPhase === "ready" && !textMode) setTextMode(true);
      preferLayout.current = false;
      setSheetPick(null);
      setPdfScrollNonce((n) => n + 1);
      setMatchNavIndex((i) => {
        const next = (i + delta + ids.length) % ids.length;
        const id = ids[next];
        if (id) {
          setPreviewUnitId(id);
          const unit = previewFile?.units.find((u) => u.id === id);
          if (unit) setPreview(unit);
          requestAnimationFrame(() => scrollToMatch(id));
        }
        return next;
      });
    },
    [previewFile, scrollToMatch, htmlPhase, textMode],
  );

  useEffect(() => {
    // A sheet opened from the tabs stays on the layout, even with no hit there.
    if (
      sheetPick !== null ||
      preferLayout.current ||
      textMode ||
      officePhase !== "ready" ||
      !previewUnitId
    ) {
      return;
    }
    const root = previewScrollRef.current;
    if (!root) return;
    const id =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(previewUnitId)
        : previewUnitId;
    const has =
      root.querySelector(`[data-preview-unit="${id}"]`) || root.querySelector("mark");
    if (!has && (previewFile?.matchIds.length ?? 0) > 0) {
      setTextMode(true);
    }
  }, [previewUnitId, textMode, officePhase, office, previewFile, sheetPick]);

  const showKeepNotice = useCallback((text: string) => {
    setKeepNotice(text);
    if (keepTimerRef.current) clearTimeout(keepTimerRef.current);
    keepTimerRef.current = setTimeout(() => setKeepNotice(""), KEEP_TOAST_MS);
  }, []);

  const closePreview = useCallback(() => {
    if (embedded) {
      onClose?.();
      return;
    }
    void invoke("hide_preview_window").catch((e) => {
      console.error(e);
    });
  }, [embedded, onClose]);

  const resolveHitPath = useCallback(async () => {
    if (!preview || !target) return "";
    const mail = outlookOpenPath(preview.path, target.path);
    if (mail) return mail;
    let path = preview.path;
    const sourceId = (target.sourceId ?? "").trim();
    if (sourceId) {
      path = await invoke<string>("llm_attached_file_path", { id: sourceId });
    }
    return path;
  }, [preview, target]);

  const openFile = useCallback(async () => {
    if (!preview || !target) return;
    setActionError("");
    try {
      const path = await resolveHitPath();
      await invoke("open_hit", { path });
    } catch (e) {
      setActionError(String(e));
    }
  }, [preview, resolveHitPath, target]);

  const openFolder = useCallback(async () => {
    if (!preview || !target) return;
    setActionError("");
    try {
      const path = await resolveHitPath();
      await invoke("open_containing_folder", { path });
    } catch (e) {
      setActionError(String(e));
    }
  }, [preview, resolveHitPath, target]);

  const rescopeToHitFolder = useCallback(async () => {
    if (!preview) return;
    setActionError("");
    let pathPrefix = "";
    let label = "";
    if (isOutlookHit(preview)) {
      const folder = (preview.mailFolder ?? "").trim();
      if (!folder) {
        setActionError(
          "このメールの Outlook フォルダ名が不明なため、フォルダ内検索できません。",
        );
        return;
      }
      pathPrefix = `mailfolder:${folder}`;
      label = formatMailScopeLabel(folder);
    } else {
      const dir = parentDir(preview.path);
      if (!dir) return;
      pathPrefix = dir;
      label = scopeChipLabel(dir);
    }
    try {
      await emit("preview-rescope", { pathPrefix, label });
      await invoke("show_popup_window");
    } catch (e) {
      setActionError(String(e));
    }
  }, [preview]);

  const keepParagraph = useCallback(
    async (noteId: "new" | string) => {
      if (!preview) return;
      const unit =
        previewFile?.units.find((u) => u.id === previewUnitId) ?? preview;
      setActionError("");
      try {
        const result = await keepToNote(
          {
            query,
            body: unit.previewText ?? null,
            snippet: unit.snippet ?? null,
            path: preview.path,
            title: preview.title,
            source: preview.source,
            docKind: preview.docKind ?? "",
            paragraphId: unit.id,
            label: unit.unitLabel ?? "",
            page: unit.page ?? preview.page ?? null,
            mailFrom: preview.mailFrom ?? "",
            mailDate: preview.mailDate ?? "",
            mailFolder: preview.mailFolder ?? "",
            highlightTerms: preview.highlightTerms ?? [],
          },
          noteId,
        );
        const dest = result.note?.title?.trim() || "無題のノート";
        if (result.created) {
          showKeepNotice(
            result.createdNote
              ? "新しいノートにキープした"
              : `『${dest}』にキープした`,
          );
        } else {
          showKeepNotice(`『${dest}』にすでにキープ済み`);
        }
      } catch (e) {
        setActionError(String(e));
      }
    },
    [preview, previewFile, previewUnitId, query, showKeepNotice],
  );

  const sendHitToChat = useCallback(
    async (threadId: "new" | string) => {
      if (!preview) return;
      const unit =
        previewFile?.units.find((u) => u.id === previewUnitId) ?? preview;
      setActionError("");
      try {
        let body = (unit.previewText ?? "").trim();
        const snippet = (unit.snippet ?? "").trim();
        const looksThin = !body || body === snippet || [...body].length < 80;
        if (looksThin && unit.id) {
          try {
            const hit = await invoke<SearchHit | null>("get_preview", {
              hitId: unit.id,
            });
            const previewText = hit?.previewText?.trim() ?? "";
            if ([...previewText].length > [...body].length) {
              body = previewText;
            }
          } catch {
            /* keep existing text */
          }
        }
        if (!body) body = snippet;
        body = formatExportBody(preview.path, body);
        if (!body.trim()) {
          setActionError(
            "本文が取れませんでした。プレビューを開いてから送ってください。",
          );
          return;
        }
        const result = await attachToChat(
          [
            {
              path: preview.path,
              title: preview.title,
              paragraphId: unit.id,
              body,
              query,
              origin: "attach",
            },
          ],
          preview.title.trim() || null,
          threadId,
        );
        const dest = result.thread?.title?.trim() || "新しい会話";
        if (result.added > 0) {
          showKeepNotice(
            result.createdThread
              ? "新しいチャットに送った"
              : `『${dest}』に追加した`,
          );
        } else if (result.skipped > 0) {
          showKeepNotice("同じ出典がすでに読込前にあります");
        } else {
          showKeepNotice("本文が空のため送れませんでした");
        }
      } catch (e) {
        setActionError(String(e));
      }
    },
    [preview, previewFile, previewUnitId, query, showKeepNotice],
  );

  const saveTranscript = useCallback(async () => {
    const sourceId = (target?.sourceId ?? "").trim();
    if (!sourceId) return;
    setActionError("");
    try {
      let result = await invoke<LlmSaveTranscript>("llm_save_source_transcript", {
        sourceId,
        overwrite: false,
      });
      if (result.existed && !result.written) {
        const ok = await confirm({
          title: "書き起こしを上書き",
          target: result.path,
          message:
            "同じ名前のファイルがすでにあります。今の内容は、新しい書き起こしに置き換わります。",
          confirmLabel: "上書き",
          destructive: true,
        });
        if (!ok) return;
        result = await invoke<LlmSaveTranscript>("llm_save_source_transcript", {
          sourceId,
          overwrite: true,
        });
      }
      if (result.written) {
        showKeepNotice(`書き起こしを保存した`);
      }
    } catch (e) {
      setActionError(String(e));
    }
  }, [target?.sourceId, showKeepNotice, confirm]);

  const previewPath = preview?.path || target?.path || "";
  const hideFolder =
    (preview ? isOutlookHit(preview) || isChatworkHit(preview) : false) ||
    previewPath.toLowerCase().startsWith("outlook:") ||
    previewPath.toLowerCase().startsWith("chatwork:") ||
    isStatutePath(previewPath, preview?.docKind);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const root = rootRef.current;
      const scope =
        (root?.closest("[data-chat-preview-pane]") as HTMLElement | null) ?? root;
      if (embedded) {
        const node = e.target;
        if (!scope || !(node instanceof Node) || !scope.contains(node)) return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        closePreview();
        return;
      }
      const fromControl = isInteractiveTarget(e.target);
      if (embedded && fromControl) return;
      // Plain Enter on a button or link belongs to that control.
      const plainEnter =
        e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey;
      if (plainEnter && fromControl) return;
      // Chat headings also use aria-expanded. Only a menu inside this view
      // should swallow the pane shortcuts.
      if (destMenuOpen(embedded ? (scope ?? document) : document)) return;
      if (!preview) return;
      if (e.key === "ArrowLeft" || e.key === "[") {
        e.preventDefault();
        stepMatch(-1);
        return;
      }
      if (e.key === "ArrowRight" || e.key === "]") {
        e.preventDefault();
        stepMatch(1);
        return;
      }
      if (e.key === "Enter" && e.shiftKey) {
        e.preventDefault();
        if (!hideFolder) void openFolder();
        return;
      }
      if (e.key === "Enter") {
        e.preventDefault();
        void openFile();
      }
    };
    if (embedded) {
      const root = rootRef.current;
      const scope =
        (root?.closest("[data-chat-preview-pane]") as HTMLElement | null) ?? root;
      if (!scope) return;
      scope.addEventListener("keydown", onKey);
      return () => scope.removeEventListener("keydown", onKey);
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [closePreview, embedded, hideFolder, openFile, openFolder, preview, stepMatch]);

  const frameClass = embedded
    ? "preview-window preview-window--embedded"
    : "preview-window";

  if (!target) {
    return (
      <div ref={rootRef} className={frameClass} style={{ fontSize: `${fontSize}px` }}>
        <section className="preview">
          <div className="preview-empty">プレビューするファイルを選んでください</div>
        </section>
      </div>
    );
  }

  const mail = preview ? isOutlookHit(preview) : false;
  const chatwork = preview ? isChatworkHit(preview) : false;
  const fromSearch = target.origin === "search";
  const isImage = (target.kind ?? "").toLowerCase() === "image";
  const remote = (target.source || "").toLowerCase() === "remote";
  const appLabel = remote ? null : officeAppLabel(target.path);
  const showOffice = officePhase === "ready" && office != null;
  const showHtml = htmlPhase === "ready" && !!htmlToken;
  const richOffice = showOffice && !textMode;
  const richHtml = showHtml && !textMode;
  const richPending =
    officePhase === "loading" ||
    htmlPhase === "loading" ||
    mdKind === "pending";
  const isPdf = fileExt(target.path) === "pdf";
  const pdfHasText = (previewFile?.units ?? []).some(
    (unit) => (unit.previewText ?? "").trim().length > 0,
  );
  const windows =
    typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
  // Windows local PDFs open on page images. Until the hit page's bitmap is
  // ready, a text PDF stays on the indexed text. Manual text never mounts the
  // page view; manual images show it immediately.
  const pdfInteractive =
    windows &&
    isPdf &&
    !remote &&
    !isImage &&
    !pdfError &&
    !loading &&
    previewFile != null;
  const showInterimText =
    pdfInteractive &&
    pdfHasText &&
    pdfImagePhase !== "ready" &&
    pdfMode === "auto";
  const showPdfImages =
    pdfInteractive &&
    pdfMode !== "text" &&
    !showInterimText &&
    (pdfMode === "image" || !pdfHasText || pdfImagePhase === "ready");
  const pdfShell =
    pdfInteractive &&
    (showInterimText ||
      showPdfImages ||
      (pdfMode === "text" && pdfHasText));
  const pdfToggleToImages = showInterimText || pdfMode === "text";
  const pdfUnit =
    previewFile?.units.find((unit) => unit.id === previewUnitId) ?? preview;
  const pdfScrollPage =
    pdfUnit?.page != null && pdfUnit.page >= 1 ? pdfUnit.page : null;
  const showMdPage = mdKind === "page" && mdText != null && !remote;
  const indexedUnits =
    previewFile && previewFile.units.length > 0 && (pdfHasText || !isPdf)
      ? previewFile.units.map((unit) => {
          const isMatch = previewFile.matchIds.includes(unit.id);
          const isActive = unit.id === previewUnitId;
          return (
            <article
              key={unit.id}
              data-preview-unit={unit.id}
              className={`preview-unit${isMatch ? " is-match" : ""}${isActive ? " is-active" : ""}`}
              onClick={() => {
                setPreviewUnitId(unit.id);
                setPreview(unit);
              }}
            >
              {unit.unitLabel ? (
                <div className="preview-unit-label">{unit.unitLabel}</div>
              ) : null}
              <PreviewBody
                hit={unit}
                query={query}
                highlightTerms={previewHighlightTerms}
              />
            </article>
          );
        })
      : null;

  const ocrCorrected =
    (ocrMarks ?? []).some((mark) => mark.aiCorrected) ||
    (previewFile?.units ?? []).some((unit) => (unit.unitLabel ?? "").includes("AI補正"));

  return (
    <div ref={rootRef} className={frameClass} style={{ fontSize: `${fontSize}px` }}>
      <section className="preview">
        {embedded ? (
          ocrCorrected ? (
            <div className="preview-title">
              <span className="ocr-mark">AI補正</span>
            </div>
          ) : null
        ) : (
          <div className="preview-title">
            {preview?.title || target.title || fileBaseName(target.path)}
            {ocrCorrected ? <span className="ocr-mark">AI補正</span> : null}
          </div>
        )}
        {(ocrMarks ?? []).some((mark) => mark.skipReason) ? (
          <p
            className="preview-ocr-skip"
            title={(ocrMarks ?? [])
              .filter((mark) => mark.skipReason)
              .map((mark) => `${mark.page}ページ: ${mark.skipReason}`)
              .join(" ")}
          >
            {(ocrMarks ?? [])
              .filter((mark) => mark.skipReason)
              .map((mark) => `${mark.page}ページ: ${mark.skipReason}`)
              .join(" ")}
          </p>
        ) : null}
        <div className="preview-path" title={preview?.path || target.path}>
          {preview && (mail || chatwork)
            ? [
                preview.mailFolder
                  ? chatwork
                    ? preview.mailFolder
                    : formatMailFolderMeta(preview.mailFolder)
                  : "",
                preview.mailFrom,
                formatMailDateYmd(preview.mailDate),
              ]
                .filter(Boolean)
                .join(" · ") || (chatwork ? "Chatwork" : "Outlook メール")
            : target.path}
        </div>
        <div className="preview-actions">
          {appLabel ? (
            <button
              type="button"
              className="preview-open-app"
              onClick={() => void openFile()}
              disabled={!preview}
            >
              {appLabel}
            </button>
          ) : (
            <button
              type="button"
              className="hit-action-btn"
              title={
                chatwork
                  ? "Chatworkで開く (Enter)"
                  : mail
                    ? "Outlookで開く (Enter)"
                    : "ファイルを開く (Enter)"
              }
              aria-label={
                chatwork ? "Chatworkで開く" : mail ? "Outlookで開く" : "ファイルを開く"
              }
              onClick={() => void openFile()}
              disabled={!preview}
            >
              <IconOpenFile />
            </button>
          )}
          {preview && !hideFolder ? (
            <button
              type="button"
              className="hit-action-btn"
              title="フォルダを開く (Shift+Enter)"
              aria-label="フォルダを開く"
              onClick={() => void openFolder()}
            >
              <IconFolder />
            </button>
          ) : null}
          {showOffice && office && (office.limitNotice || textMode) ? (
            <button
              type="button"
              className="preview-open-app"
              onClick={() => {
                setTextMode((current) => {
                  const next = !current;
                  preferLayout.current = !next;
                  return next;
                });
              }}
            >
              {textMode ? "レイアウトで表示" : "テキストで表示"}
            </button>
          ) : null}
          {windows && isPdf && !remote && !isImage && !pdfError && previewFile ? (
            <button
              type="button"
              className="preview-open-app"
              onClick={() => setPdfMode(pdfToggleToImages ? "image" : "text")}
            >
              {pdfToggleToImages ? "ページ画像で表示" : "文字で表示"}
            </button>
          ) : null}
          {showHtml ? (
            <button
              type="button"
              className="preview-open-app"
              onClick={() => setTextMode((current) => !current)}
            >
              {textMode ? "HTMLで表示" : "テキストで表示"}
            </button>
          ) : null}
          {fromSearch ? (
            <button
              type="button"
              className="hit-action-btn"
              title="このフォルダ内で再検索"
              aria-label="このフォルダ内で再検索"
              onClick={() => void rescopeToHitFolder()}
              disabled={!preview}
            >
              <IconRescope />
            </button>
          ) : null}
          <NoteDestPicker
            buttonClassName="hit-action-btn"
            title={mail ? "このメールをノートにキープ" : "この段落をノートにキープ"}
            ariaLabel="ノートにキープ"
            disabled={!preview}
            onPick={(id) => void keepParagraph(id)}
          >
            <IconKeep />
          </NoteDestPicker>
          <ChatDestPicker
            buttonClassName="hit-action-btn"
            title={mail ? "このメールをチャットに送る" : "この段落をチャットに送る"}
            ariaLabel="チャットに送る"
            disabled={!preview}
            onPick={(id) => void sendHitToChat(id)}
          >
            <IconChat />
          </ChatDestPicker>
          {isImage && canSaveTranscript ? (
            <button
              type="button"
              className="hit-action-btn"
              title="書き起こしを Markdown で保存"
              aria-label="書き起こしを保存"
              onClick={() => void saveTranscript()}
            >
              <IconSave />
            </button>
          ) : null}
          {embedded ? null : (
            <button
              type="button"
              className="hit-action-btn"
              title="閉じる (Esc)"
              aria-label="閉じる"
              onClick={() => closePreview()}
            >
              <IconClose />
            </button>
          )}
        </div>
        {keepNotice ? <div className="preview-notice">{keepNotice}</div> : null}
        {actionError ? <div className="preview-error">{actionError}</div> : null}
        {(previewFile?.matchIds.length ?? 0) > 1 && !isImage && !richPending ? (
          <div className="preview-occ-nav" aria-live="polite">
            <button
              type="button"
              title="前のマッチへスクロール (←)"
              aria-label="前のマッチ"
              onClick={() => stepMatch(-1)}
            >
              ←
            </button>
            <span className="preview-occ-label">
              マッチ {matchNavIndex + 1} / {previewFile?.matchIds.length}
              {preview?.page != null ? ` · p.${preview.page}` : ""}
            </span>
            <button
              type="button"
              title="次のマッチへスクロール (→)"
              aria-label="次のマッチ"
              onClick={() => stepMatch(1)}
            >
              →
            </button>
          </div>
        ) : null}
        {remotePreviewNote ? (
          <div className="preview-excerpt-note">{remotePreviewNote}</div>
        ) : null}
        {preview?.source === "remote" && remotePreviewMode === "full" ? (
          <span className="preview-remote-badge" aria-label="リモート">
            リモート
          </span>
        ) : null}
        {!richOffice && layoutNotice ? (
          <div className="preview-excerpt-note">{layoutNotice}</div>
        ) : null}
        {showOffice && office?.limitNotice ? (
          <div className="preview-excerpt-note">
            <span>{office.limitNotice}</span>
          </div>
        ) : null}
        {pdfError ? (
          <div className="preview-excerpt-note">{pdfError}</div>
        ) : null}
        {showHtml && !textMode ? (
          <div className="preview-excerpt-note">
            <span>外部の画像・スタイル・スクリプトは読み込みません</span>
          </div>
        ) : null}
        {previewFile?.excerpt &&
        preview &&
        !isImage &&
        !richOffice &&
        !richHtml &&
        !showMdPage &&
        !isJsonPath(preview.path) ? (
          <div className="preview-excerpt-note">
            長いファイルのため、マッチ周辺の抜粋です
          </div>
        ) : null}
        <div className="preview-scroll" ref={previewScrollRef}>
          <PreviewBodyBoundary key={target.path} resetKey={previewUnitId}>
          {richOffice && office ? (
            <OfficeLayout
              doc={office}
              query={query}
              highlightTerms={previewHighlightTerms}
              sheetIndex={sheetIndex}
              onSheetIndex={setSheetPick}
              anchorId={previewUnitId}
              anchorText={preview?.previewText ?? ""}
            />
          ) : richHtml && htmlToken ? (
            <div className="indexed-html">
              {/* Unsandboxed so the shell keeps the htmlpreview origin. The shell's frame is sandboxed and its CSP blocks the network. */}
              <iframe
                className="indexed-html-frame"
                title="HTMLのプレビュー"
                referrerPolicy="no-referrer"
                src={htmlPreviewTokenSrc(htmlToken, windows)}
              />
            </div>
          ) : richPending ? (
            <div className="preview-empty">読み込み中…</div>
          ) : pdfShell ? (
            <>
              {showPdfImages ? null : indexedUnits}
              {showInterimText || showPdfImages ? (
                <PdfPages
                  key={target.path}
                  path={target.path}
                  scrollRef={previewScrollRef}
                  page={pdfScrollPage}
                  scrollNonce={pdfScrollNonce}
                  quiet={showInterimText}
                  marks={ocrMarks}
                  onReady={() => setPdfImagePhase("ready")}
                  onError={(message) => {
                    if (pdfModeRef.current === "text") return;
                    setPdfError(message);
                    setPdfMode("text");
                  }}
                />
              ) : null}
            </>
          ) : showMdPage && mdText != null ? (
            <MarkdownPage text={mdText} />
          ) : isImage ? (
            <div className="preview-image-wrap">
              {loading && imagePages.length === 0 && !imageUrl ? (
                <div className="preview-empty">読み込み中…</div>
              ) : imagePages.length > 0 ? (
                imagePages.map((page) => (
                  <div key={page.id} className="preview-image-page">
                    {imagePages.length > 1 && page.pageNo != null ? (
                      <div className="preview-image-page-label">
                        {page.pageNo}ページ目
                      </div>
                    ) : null}
                    {page.url ? (
                      <img
                        className="preview-image"
                        src={page.url}
                        alt={
                          page.pageNo != null
                            ? `${preview?.title || target.title || "添付画像"} ${page.pageNo}ページ目`
                            : preview?.title || target.title || "添付画像"
                        }
                      />
                    ) : page.imageError ? (
                      <div className="preview-empty">画像を表示できませんでした</div>
                    ) : loading ? (
                      <div className="preview-empty">読み込み中…</div>
                    ) : (
                      <div className="preview-empty">画像を表示できませんでした</div>
                    )}
                    {page.body.trim() ? (
                      <pre className="preview-body preview-image-transcript">
                        {page.body}
                      </pre>
                    ) : (
                      <div className="preview-excerpt-note">
                        書き起こしがまだありません
                      </div>
                    )}
                  </div>
                ))
              ) : imageUrl ? (
                <img
                  className="preview-image"
                  src={imageUrl}
                  alt={preview?.title || target.title || "添付画像"}
                />
              ) : (
                <div className="preview-empty">画像を表示できませんでした</div>
              )}
            </div>
          ) : loading && !previewFile ? (
            <div className="preview-empty">読み込み中…</div>
          ) : preview && isJsonPath(preview.path) ? (
            <PreviewBody
              hit={preview}
              query={query}
              highlightTerms={previewHighlightTerms}
            />
          ) : indexedUnits ? (
            indexedUnits
          ) : (
            <div className="preview-empty">本文を表示できませんでした</div>
          )}
          </PreviewBodyBoundary>
        </div>
        <div className="preview-hint">
          {(previewFile?.matchIds.length ?? 0) > 1 && !richPending
            ? "←→ マッチへ移動 · Esc で閉じる"
            : "Esc で閉じる"}
        </div>
      </section>
      {confirmDialog}
    </div>
  );
}
