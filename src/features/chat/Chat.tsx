import {
  Fragment,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type SyntheticEvent as ReactSyntheticEvent,
} from "react";
import { flushSync } from "react-dom";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import ChatScopePicker from "./ChatScopePicker";
import ChatNotePicker from "./ChatNotePicker";
import ModelSwitcher from "./ModelSwitcher";
import PromptLibrary from "./PromptLibrary";
import { useConfirm } from "../../components/ConfirmDialog";
import { applyComposerHeight } from "./composerSize";
import { isImeEnter } from "./imeEnter";
import { decideAppKey, isEditableTarget, modalBlocksAppKeys } from "../../appKeys";
import { AssistantBody } from "./AssistantBody";
import { snippetTitle, type ChatSnippet } from "./chatBlockPane";
import { ChatSnippetPane } from "./ChatSnippetPane";
import { shouldReusePrompt, shouldSteer } from "./chatSend";
import { UserPromptBody } from "./UserPromptBody";
import {
  foreignCharNoticeForAssistant,
  hanMapNote,
  HAN_REWRITE_NOTE,
  HAN_REWRITE_STOPPED_NOTE,
  foreignNoticeText,
  parseScriptFix,
  recentUserText,
} from "./japaneseHan";
import { OfficeFileCards } from "./OfficeFileCard";
import { NoteOpenCards } from "./NoteOpenCard";
import { noteIdFromArgosHref } from "./assistantMd";
import { noteLinksByMessage } from "./noteLinks";
import { officeCardsByMessage, type OfficeCardFile } from "./officeCards";
import { OutputPaneBody } from "./OutputPaneBody";
import { ChatTimelinePane } from "./ChatTimelinePane";
import {
  TIMELINE_HIGHLIGHT_CLASS,
  TIMELINE_PANE_TITLE,
  jumpToTimelineMessage,
  timelineEntries,
  useTimelineHighlight,
} from "./chatTimeline";
import {
  PREVIEW_PANE_MIN,
  PREVIEW_PANE_WIDTH_KEY,
  previewPaneMaxWidth,
  chatGridColumns,
  clampPreviewPaneWidth,
  emptyOutputWatch,
  findOutputFile,
  loadPreviewPaneWidth,
  noteOutputBaseline,
  outputFileNames,
  primeOutputWatch,
  readChatWindowWidth,
  CHAT_PREVIEW_NARROW_WIDTH,
  shouldAutoOpenPreview,
  sidebarCollapseForOpen,
  takeFreshOutputNames,
  type OutputWatch,
} from "./chatPreviewPane";
import { parseOfficeFileNotice } from "./officeFile";
import { parseSettingConfirm } from "./settingConfirm";
import { fileGrainConfirmMessage } from "./contextEstimate";
import { ChatContextQuiet } from "./ChatContextQuiet";
import { ChatEmptyContinue } from "./ChatEmptyContinue";
import OcrProgressHint from "../ocr/OcrProgressHint";
import {
  recentNotesForContinue,
  unreadRoutineRunsForContinue,
  type ContinueNote,
  type ContinueRoutineRun,
} from "./chatContinuation";
import { isPartialAssistantKind } from "./answerCompleteness";
import {
  applyChatDelta,
  dropLastLiveInstruction,
  followAfterUserScroll,
  isAtBottom,
  messageListKey,
  planLiveTail,
  queueLiveInstruction,
  shouldFollowScrollToBottom,
  UNAPPLIED_INSTRUCTION_KIND,
  UNAPPLIED_INSTRUCTION_LABEL,
  type LiveGeneration,
} from "./chatLive";
import { createLiveStreamBatcher, type LiveStreamBatcher } from "./chatLiveBatch";
import {
  countLiveSteps,
  danglingSearchSources,
  isCandidateSource,
  isDiscoveredSearchSource,
  isNoteSource,
  layoutTranscript,
  liveActivityLabel,
  liveProcessEntries,
  planSearchBadges,
  showsUncitedNotice,
  sourcesForFinishedAnswer,
  toolCallNames,
  UNCITED_ANSWER_NOTICE,
} from "./chatReadability";
import { CHAT_STALL_LABEL, CHAT_STALL_MS } from "./chatStall";
import { isSubagentWorking, SUBAGENT_WORKING_LABEL } from "./chatSubagent";
import { ProcessDisclosure, SearchResultDisclosure } from "./chatTranscript";
import { answerMetricsLabel } from "./answerMetrics";
import { useWindowFontSize } from "../settings/windowFontSize";
import { pendingAriaLabel, pendingBadgeLabel } from "../routines/pendingBadge";
import { usePendingCount } from "../routines/usePendingCount";
import "../routines/pendingBadge.css";
import { useChatUnread } from "./useChatUnread";
import { clearChatUnreadThread, reportChatViewport } from "./chatUnreadViewport";
import { chatSentAtIso, formatChatSentAt } from "./chatSentAt";
import { answerCompletenessLabel } from "./answerCompleteness";
import { noticeFromSend, SummaryAfterMessage } from "./conversationSummary";
import {
  composerFocusLanded,
  planChatShortcut,
  shortcutInputLocked,
} from "./chatShortcut";
import { useChatContextMeter } from "./useChatContextMeter";
import { editOfficeFileLink } from "./officeOutput";
import { shouldRestoreDraft } from "./refusedSend";
import {
  bytesToBase64,
  chooseClipboardPaste,
  pasteBlockedMessage,
  pastedImageSizeError,
  pastedImageTypeError,
} from "./pasteImage";
import NoteDestPicker from "../notes/NoteDestPicker";
import PreviewView from "../preview/PreviewView";
import { fileBaseName, outlookOpenPath } from "../preview/hitMeta";
import type { PreviewTarget } from "../preview/types";
import { highlightText } from "../search/highlightText";
import {
  fileLabel,
  groupOcrState,
  groupSources,
  imageGroupKey,
  isImageSource,
  isRemoteSource,
  isWebSource,
  ocrIncomplete,
  openableCitesFromGroups,
} from "./sourceGroups";
import "./chat.css";

const USER_SCROLL_TAIL_MS = 300;
const SCROLL_KEYS = new Set([
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "PageUp",
  "PageDown",
  "Home",
  "End",
  " ",
]);

type LlmThreadRow = {
  id: string;
  title: string;
  /** Per-thread index search. Missing means on, including threads saved before the toggle. */
  searchEnabled?: boolean;
  /** Folder scope for index searches in this thread. Empty means the whole index. */
  pathPrefix?: string;
  noteId?: string;
  sortOrder?: number;
  createdAt: number;
  updatedAt: number;
  summary?: string;
  summaryThroughId?: string;
};

type LlmMessageRow = {
  id: string;
  threadId: string;
  role: string;
  content: string;
  createdAt: number;
  reasoning?: string;
  toolCalls?: string;
  toolCallId?: string;
  toolName?: string;
  /** "notice" is shown in the chat and left out of the token estimate.
   *  "unapplied" is an instruction the generation ended without taking in.
   *  "retried" / "continued" / "incomplete" stay in the transcript and carry a small label. */
  kind?: string;
  /** Reply text before foreign-script correction. Empty when nothing was changed. */
  originalContent?: string;
  /** JSON `{fixes, rewritten}` for the notice under the reply. */
  scriptFix?: string;
  /** Wall time of the send that produced this answer. 0 or missing on older rows. */
  elapsedMs?: number;
  generatedTokens?: number;
  tokensEstimated?: boolean;
  decodeMs?: number | null;
};

type LlmSourceRow = {
  id: string;
  threadId: string;
  sortOrder: number;
  origin: string;
  path: string;
  title: string;
  paragraphId: string;
  body: string;
  query: string;
  createdAt: number;
  grain?: string;
  injectedUserMessageId?: string;
  citedAssistantMessageId?: string;
  citeNo?: number;
  kind?: string;
  storedRelpath?: string;
  ocrStatus?: string;
};

type LlmFilePreview = {
  chars: number;
  units: number;
  hardCap: number;
};

type LlmFileGrainMeter = {
  tokens: number;
  bodyTrimmed: boolean;
};

type LlmGrainResult = {
  source: LlmSourceRow;
  sources: LlmSourceRow[];
  removed: number;
};

type LlmAttachFilesResult = {
  thread: LlmThreadRow;
  sources: LlmSourceRow[];
  added: number;
  skipped: number;
  createdThread: boolean;
  errors: { path: string; message: string }[];
  remoteOcr: boolean;
  ocrStarted: boolean;
  warnings?: string[];
};

type SettingsData = {
  fontSize: number;
  llmMaxContextTokens?: number;
  searxngUrl?: string;
  searchMode?: string;
};

type ThinkingBudgetStatus = {
  state: string;
  tokens?: number | null;
};

type LlmSendResult = {
  thread: LlmThreadRow;
  userMessage: LlmMessageRow;
  assistantMessage: LlmMessageRow | null;
  cancelled: boolean;
  error: string | null;
  truncated?: boolean;
  contextTokens?: number;
  thinkingBudgetState?: string;
  thinkingBudgetTokens?: number | null;
  warning?: string | null;
};

type LlmChatDelta = {
  requestId: string;
  threadId: string;
  text: string;
  kind?: string;
};

type ThreadBanner = {
  error: string;
  notice: string;
  restoreDraft: string | null;
  retryPrompt: string | null;
};

function bannerFromResult(
  text: string,
  source: "draft" | "resend",
  result: LlmSendResult,
): ThreadBanner {
  if (result.cancelled) {
    return {
      error: "生成を停止しました。",
      notice: "",
      restoreDraft: null,
      retryPrompt: text,
    };
  }
  if (result.error) {
    return {
      error: result.error,
      notice: "",
      restoreDraft: source === "draft" && shouldRestoreDraft(result.error) ? text : null,
      retryPrompt: text,
    };
  }
  const note = noticeFromSend(result.warning, !!result.truncated);
  if (note) return { error: "", notice: note, restoreDraft: null, retryPrompt: null };
  return { error: "", notice: "", restoreDraft: null, retryPrompt: null };
}

function livePartialText(live: LiveGeneration | null, threadId: string): string {
  if (!live || live.threadId !== threadId) return "";
  if (live.stream.trim()) return live.stream;
  for (let index = live.steps.length - 1; index >= 0; index -= 1) {
    const step = live.steps[index];
    if (step?.kind === "aside" && step.text.trim()) return step.text;
  }
  return "";
}

function nextLivePartialId(threadId: string, kind: "stopped" | "interrupted"): string {
  const nonce =
    typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(16).slice(2)}`;
  return `partial-${threadId}-${kind}-${nonce}`;
}

export function keepLivePartial(
  messages: LlmMessageRow[],
  threadId: string,
  text: string,
  kind: "stopped" | "interrupted",
): LlmMessageRow[] {
  const trimmed = text.trim();
  if (!trimmed) return messages;
  const last = messages[messages.length - 1];
  if (last?.role === "assistant" && last.content.trim() === trimmed) return messages;
  if (messages.some((row) => row.role === "assistant" && isPartialAssistantKind(row.kind) && row.content.trim() === trimmed)) {
    return messages;
  }
  // A completeness rewrite can leave a different live string after the first
  // answer was already saved. Do not add a second bubble for that turn.
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const row = messages[index];
    if (row?.role === "user") break;
    if (row?.role === "assistant" && row.content.trim()) return messages;
  }
  return [
    ...messages,
    {
      id: nextLivePartialId(threadId, kind),
      threadId,
      role: "assistant",
      content: trimmed,
      createdAt: Math.floor(Date.now() / 1000),
      kind,
    },
  ];
}

const ATTACH_EXTENSIONS = [
  "pdf",
  "docx",
  "doc",
  "xlsx",
  "xls",
  "txt",
  "md",
  "markdown",
  "json",
  "html",
  "htm",
  "jtd",
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
];

function sleep(ms: number) {
  return new Promise<void>((resolve) => setTimeout(resolve, ms));
}

function attachFollowup(result: LlmAttachFilesResult): { error: string; notice: string } {
  const error = result.errors
    .map((item) => item.message)
    .filter((message) => message.trim())
    .join("\n");
  const notice = [
    result.skipped > 0 ? "同じ出典がすでに読込前にあります" : "",
    result.remoteOcr ? "画像は設定中の LLM サーバへ送られます" : "",
    ...(result.warnings ?? []),
  ]
    .filter(Boolean)
    .join(" · ");
  return { error, notice };
}

function formatInvokeError(e: unknown): string {
  if (e instanceof Error) return e.message;
  if (typeof e === "string") return e;
  if (e && typeof e === "object" && "message" in e) {
    return String((e as { message: unknown }).message);
  }
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

function UserPromptSentAt({ createdAt }: { createdAt?: number }) {
  const label = formatChatSentAt(createdAt);
  const iso = chatSentAtIso(createdAt);
  if (!label || !iso) return null;
  return (
    <time className="chat-msg-sent-at" dateTime={iso}>
      {label}
    </time>
  );
}

async function waitReady(maxAttempts = 50): Promise<void> {
  for (let attempt = 0; attempt < maxAttempts; attempt++) {
    try {
      const ready = await invoke<boolean>("is_app_ready");
      if (ready) return;
    } catch {
      /* still starting */
    }
    await sleep(Math.min(50 * 2 ** Math.min(attempt, 4), 1000));
  }
}

function sourceLabel(s: LlmSourceRow): string {
  const t = s.title.trim();
  if (t) return t;
  const p = s.path.trim();
  if (p) return p;
  return "出典";
}

function isFileGrain(s: LlmSourceRow): boolean {
  return (s.grain ?? "unit").toLowerCase() === "file";
}

function sourceCanExpand(s: LlmSourceRow): boolean {
  if (isImageSource(s)) return false;
  if (isWebSource(s)) return false;
  if (isRemoteSource(s)) return false;
  if (!s.path.trim()) return false;
  if (isFileGrain(s) && !(s.paragraphId ?? "").trim()) return false;
  return true;
}

function noteIdOf(s: { path: string }): string {
  const path = s.path.trim();
  return path.startsWith("note:") ? path.slice("note:".length) : "";
}

type ChatPreviewItem =
  | { kind: "output"; file: OfficeCardFile }
  | { kind: "source"; target: PreviewTarget }
  | { kind: "timeline" }
  | { kind: "snippet"; snippet: ChatSnippet };

function previewItemTitle(item: ChatPreviewItem): string {
  if (item.kind === "timeline") return TIMELINE_PANE_TITLE;
  if (item.kind === "output") return item.file.name;
  if (item.kind === "snippet") return snippetTitle(item.snippet);
  const title = item.target.title?.trim();
  if (title) return title;
  return fileBaseName(item.target.path) || "プレビュー";
}

function readStoredPaneWidth(): number {
  try {
    return loadPreviewPaneWidth(localStorage.getItem(PREVIEW_PANE_WIDTH_KEY));
  } catch {
    return loadPreviewPaneWidth(null);
  }
}

function sourceOpenTitle(s: LlmSourceRow): string {
  if (isNoteSource(s)) return "ノートを開く";
  return isWebSource(s) ? "ブラウザで開く" : "プレビュー";
}

function isPendingSource(s: LlmSourceRow): boolean {
  const injected = (s.injectedUserMessageId ?? "").trim();
  if (injected) return false;
  return (s.origin ?? "attach").toLowerCase() !== "tool";
}

function isUncitedToolSource(s: LlmSourceRow): boolean {
  const injected = (s.injectedUserMessageId ?? "").trim();
  return !injected && (s.origin ?? "").toLowerCase() === "tool" && !isCandidateSource(s);
}

function citedForMessage(
  sources: LlmSourceRow[],
  messageId: string,
): LlmSourceRow[] {
  return sources
    .filter((s) => (s.citedAssistantMessageId ?? "") === messageId)
    .sort((a, b) => (a.citeNo ?? 0) - (b.citeNo ?? 0) || a.sortOrder - b.sortOrder);
}

function chipLabel(s: LlmSourceRow): string {
  return imageGroupKey(s) ? fileLabel(s) : sourceLabel(s);
}

function citePrefix(n: number): string {
  return n > 0 ? `[${n}] ` : "";
}

function CiteChip({
  source,
  citeNo,
  label,
  onOpen,
}: {
  source: LlmSourceRow;
  citeNo: number;
  label: string;
  onOpen: (source: LlmSourceRow) => void;
}) {
  const path = source.path.trim();
  const text = `${citePrefix(citeNo)}${label}`;
  return (
    <span className="chat-cite-row">
      {path ? (
        <button
          type="button"
          className="chat-cite-badge clickable btn btn-text"
          title={sourceOpenTitle(source)}
          onClick={() => onOpen(source)}
        >
          {text}
        </button>
      ) : (
        <span className="chat-cite-badge">{text}</span>
      )}
    </span>
  );
}

function IconOpenFile() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
      <path
        fill="currentColor"
        d="M14 3h7v7h-2V6.41l-9.29 9.3-1.42-1.42 9.3-9.29H14V3zM5 5h6v2H7v10h10v-4h2v6H5V5z"
      />
    </svg>
  );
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

function IconNotes() {
  return (
    <NavIcon>
      <path d="M3.5 3.25h9A1.25 1.25 0 0 1 13.75 4.5v7A1.25 1.25 0 0 1 12.5 12.75h-9A1.25 1.25 0 0 1 2.25 11.5v-7A1.25 1.25 0 0 1 3.5 3.25Z" />
      <path d="M5.25 6.25h5.5" />
      <path d="M5.25 8.75h4" />
    </NavIcon>
  );
}

function IconRoutines() {
  return (
    <NavIcon>
      <circle cx="8" cy="8" r="5.25" />
      <path d="M8 5.25V8l2 1.25" />
    </NavIcon>
  );
}

function IconSidebar() {
  return (
    <NavIcon>
      <rect x="2.25" y="2.75" width="11.5" height="10.5" rx="1.5" />
      <path d="M6.25 2.75v10.5" />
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

function ActionIcon({ children }: { children: ReactNode }) {
  return (
    <svg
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

function IconGrip() {
  return (
    <ActionIcon>
      <circle cx="6" cy="4" r="0.9" fill="currentColor" stroke="none" />
      <circle cx="10" cy="4" r="0.9" fill="currentColor" stroke="none" />
      <circle cx="6" cy="8" r="0.9" fill="currentColor" stroke="none" />
      <circle cx="10" cy="8" r="0.9" fill="currentColor" stroke="none" />
      <circle cx="6" cy="12" r="0.9" fill="currentColor" stroke="none" />
      <circle cx="10" cy="12" r="0.9" fill="currentColor" stroke="none" />
    </ActionIcon>
  );
}

function IconTrash() {
  return (
    <ActionIcon>
      <path d="M3.5 5.5h9" />
      <path d="M6 5.5V4.25A1.25 1.25 0 0 1 7.25 3h1.5A1.25 1.25 0 0 1 10 4.25V5.5" />
      <path d="M5 5.5l.5 7h5l.5-7" />
    </ActionIcon>
  );
}

function foreignReplyNotice(content: string, toolCalls?: string): string | null {
  return foreignCharNoticeForAssistant(content, toolCalls ?? "");
}

function OriginalReply({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="chat-original-reply">
      <button
        type="button"
        className="chat-original-toggle btn btn-secondary"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        元の回答を見る
      </button>
      {open ? <div className="chat-original-reply-body">{text}</div> : null}
    </div>
  );
}

function ForeignReplyFoot({
  content,
  toolCalls,
  originalContent,
  scriptFix,
  userText,
}: {
  content: string;
  toolCalls?: string;
  originalContent?: string;
  scriptFix?: string;
  /** Recent user turns, so a requested translation is not warned about. */
  userText?: string;
}) {
  const fix = parseScriptFix(scriptFix);
  const mapNote = hanMapNote(fix?.fixes ?? []);
  const rewriteNote = fix?.rewritten ? HAN_REWRITE_NOTE : null;
  const stoppedNote = fix?.rewriteStopped ? HAN_REWRITE_STOPPED_NOTE : null;
  const warning = fix?.suppressWarning
    ? null
    : foreignReplyNotice(foreignNoticeText(userText ?? "", content), toolCalls);
  const original = (originalContent ?? "").trim();
  if (!mapNote && !rewriteNote && !stoppedNote && !warning && !original) return null;
  return (
    <>
      {mapNote ? <p className="chat-foreign-notice">{mapNote}</p> : null}
      {rewriteNote ? <p className="chat-foreign-notice">{rewriteNote}</p> : null}
      {stoppedNote ? <p className="chat-foreign-notice">{stoppedNote}</p> : null}
      {warning ? <p className="chat-foreign-notice">{warning}</p> : null}
      {original ? <OriginalReply text={original} /> : null}
    </>
  );
}

function matchesListQuery(text: string, query: string): boolean {
  const q = query.trim().normalize("NFKC").toLowerCase();
  if (!q) return true;
  return text.normalize("NFKC").toLowerCase().includes(q);
}

function threadListTitle(t: { title: string }): string {
  return t.title.trim() || "新しい会話";
}

/** HTML5 DnD is blocked while the chat window has Tauri file-drop enabled. */
function reorderIds(
  ids: string[],
  sourceId: string,
  targetId: string,
): string[] | null {
  if (sourceId === targetId) return null;
  const from = ids.indexOf(sourceId);
  const to = ids.indexOf(targetId);
  if (from < 0 || to < 0) return null;
  const next = [...ids];
  next.splice(from, 1);
  next.splice(to, 0, sourceId);
  return next;
}

function threadIdFromPoint(x: number, y: number): string | null {
  const node = document.elementFromPoint(x, y);
  if (!(node instanceof Element)) return null;
  const item = node.closest(".chat-thread-item");
  return item instanceof HTMLElement ? (item.dataset.threadId ?? null) : null;
}

const THREAD_DRAG_THRESHOLD = 4;

type ThreadDragSession = {
  pointerId: number;
  sourceId: string;
  overId: string | null;
  started: boolean;
  startX: number;
  startY: number;
  offsetX: number;
  offsetY: number;
  ghost: HTMLElement | null;
};

function moveThreadDragGhost(ghost: HTMLElement, x: number, y: number) {
  ghost.style.transform = `translate(${Math.round(x)}px, ${Math.round(y)}px)`;
}

function makeThreadDragGhost(
  item: HTMLElement,
  x: number,
  y: number,
): HTMLElement {
  const rect = item.getBoundingClientRect();
  const cs = getComputedStyle(item);
  const ghost = item.cloneNode(true) as HTMLElement;
  ghost.removeAttribute("data-thread-id");
  ghost.classList.add("chat-thread-item--ghost");
  ghost.setAttribute("aria-hidden", "true");
  ghost.style.width = `${rect.width}px`;
  ghost.style.fontSize = cs.fontSize;
  ghost.style.color = cs.color;
  ghost.querySelectorAll("button, input").forEach((el) => {
    el.setAttribute("tabindex", "-1");
  });
  moveThreadDragGhost(ghost, x, y);
  document.body.appendChild(ghost);
  return ghost;
}

const SIDEBAR_MIN = 160;
const SIDEBAR_MAX = 420;
const SIDEBAR_DEFAULT = 220;
const SIDEBAR_WIDTH_KEY = "argos.chat.sidebarWidth";

function clampSidebarWidth(w: number, containerWidth?: number): number {
  const maxByWindow =
    containerWidth && containerWidth > 0
      ? Math.max(SIDEBAR_MIN, Math.floor(containerWidth * 0.5))
      : SIDEBAR_MAX;
  const max = Math.min(SIDEBAR_MAX, maxByWindow);
  return Math.min(max, Math.max(SIDEBAR_MIN, Math.round(w)));
}

function loadSidebarWidth(): number {
  try {
    const raw = localStorage.getItem(SIDEBAR_WIDTH_KEY);
    if (!raw) return SIDEBAR_DEFAULT;
    const n = Number(raw);
    if (!Number.isFinite(n)) return SIDEBAR_DEFAULT;
    return clampSidebarWidth(n);
  } catch {
    return SIDEBAR_DEFAULT;
  }
}

export default function Chat() {
  const [threads, setThreads] = useState<LlmThreadRow[]>([]);
  const [active, setActive] = useState<LlmThreadRow | null>(null);
  const [messages, setMessages] = useState<LlmMessageRow[]>([]);
  const [sources, setSources] = useState<LlmSourceRow[]>([]);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState("");
  const [retryPrompt, setRetryPrompt] = useState("");
  const { confirm, confirmDialog } = useConfirm();
  const [notice, setNotice] = useState("");
  const [summaryNoteId, setSummaryNoteId] = useState("");
  function setChatNotice(text: string, noteId = "") {
    setNotice(text);
    setSummaryNoteId(noteId);
  }
  const [busy, setBusy] = useState(false);
  const [stalled, setStalled] = useState(false);
  const lastProgressAtRef = useRef(Date.now());
  const [confirmingId, setConfirmingId] = useState<string | null>(null);
  const confirmingRef = useRef<string | null>(null);
  const [ocrBusy, setOcrBusy] = useState(false);
  const [attaching, setAttaching] = useState(false);
  const [dropActive, setDropActive] = useState(false);
  const [live, setLive] = useState<LiveGeneration | null>(null);
  const [followBottom, setFollowBottom] = useState(true);
  const [detailsHold, setDetailsHold] = useState(false);
  const [summarizing, setSummarizing] = useState(false);
  const fontSize = useWindowFontSize();
  const [maxContextTokens, setMaxContextTokens] = useState(131_072);
  const [thinkingBudget, setThinkingBudget] = useState<ThinkingBudgetStatus>({
    state: "unknown",
  });
  const [activeModel, setActiveModel] = useState("");
  const [searxngUrl, setSearxngUrl] = useState("");
  const [searchMode, setSearchMode] = useState("local");
  const [webSearch, setWebSearch] = useState(false);
  const [indexedFolderCount, setIndexedFolderCount] = useState<number | null>(null);
  const [continueNotes, setContinueNotes] = useState<ContinueNote[]>([]);
  const [continueRuns, setContinueRuns] = useState<ContinueRoutineRun[]>([]);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const listSearchRef = useRef<HTMLInputElement | null>(null);
  const [sidebarWidth, setSidebarWidth] = useState(loadSidebarWidth);
  const [resizingSidebar, setResizingSidebar] = useState(false);
  const [paneWidth, setPaneWidth] = useState(readStoredPaneWidth);
  const [paneContainerWidth, setPaneContainerWidth] = useState(0);
  const [resizingPane, setResizingPane] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const pendingCount = usePendingCount();
  const pendingBadge = pendingBadgeLabel(pendingCount);
  const { threadIds: unreadThreadIds } = useChatUnread();
  const unreadThreadSet = useMemo(() => new Set(unreadThreadIds), [unreadThreadIds]);
  const [chatPreview, setChatPreview] = useState<ChatPreviewItem | null>(null);
  const chatPreviewRef = useRef<ChatPreviewItem | null>(null);
  chatPreviewRef.current = chatPreview;
  const { hitId: timelineHitId, flash: flashTimelineHit } = useTimelineHighlight();
  const [threadDragId, setThreadDragId] = useState<string | null>(null);
  const [listQuery, setListQuery] = useState("");
  const [contentHitIds, setContentHitIds] = useState<string[] | null>(null);
  const [searchMemory, setSearchMemory] = useState<Record<string, LlmSourceRow[]>>({});
  const listRef = useRef<HTMLDivElement | null>(null);
  const logContentRef = useRef<HTMLDivElement | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const bootstrappingRef = useRef(false);
  const activeIdRef = useRef<string | null>(null);
  const syncChatViewport = useCallback(() => {
    void reportChatViewport(activeIdRef.current);
  }, []);
  const busyRef = useRef(false);
  const ocrBusyRef = useRef(false);
  const attachingRef = useRef(false);
  const liveRef = useRef<LiveGeneration | null>(null);
  const liveBatcherRef = useRef<LiveStreamBatcher | null>(null);
  /** Message ids already on screen when this generation started. */
  const generationMessageIds = useRef<Set<string>>(new Set());
  const generationPromptRef = useRef("");
  const searchSeenRef = useRef(new Map<string, Map<string, LlmSourceRow>>());
  const pendingThreadId = useRef<string | null>(null);
  const contentEpoch = useRef(0);
  const outputWatchRef = useRef<OutputWatch>(emptyOutputWatch());
  const heldBanners = useRef(new Map<string, ThreadBanner>());
  const followRef = useRef(true);
  const showLiveRef = useRef(false);
  const programmaticScroll = useRef(false);
  const scrollAnchor = useRef(0);
  const wasAtBottomRef = useRef(true);
  const detailsHoldRef = useRef(false);
  const userScrollUntilRef = useRef(0);
  const scrollbarPointerRef = useRef(false);
  const liveMessageRef = useRef<HTMLElement | null>(null);
  const liveHeightRef = useRef(0);
  const logObserverRef = useRef<ResizeObserver | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const shortcutFocusPending = useRef(false);
  const openFromShortcutRef = useRef<(threadId: string) => void>(() => {});
  const selectThreadRef = useRef<(id: string) => Promise<void>>(async () => {});
  const honorExternalActiveThreadRef = useRef<() => Promise<void>>(async () => {});
  const threadsRef = useRef(threads);
  const messagesRef = useRef(messages);
  const seenMessageKeyRef = useRef("");
  const threadDragRef = useRef<ThreadDragSession | null>(null);
  threadsRef.current = threads;
  messagesRef.current = messages;

  useEffect(() => {
    const id = active?.id ?? null;
    const pending = pendingThreadId.current;
    if (pending && pending !== id) return;
    activeIdRef.current = id;
  }, [active]);

  useEffect(() => {
    busyRef.current = busy;
  }, [busy]);

  useEffect(() => {
    ocrBusyRef.current = ocrBusy;
  }, [ocrBusy]);

  useEffect(() => {
    attachingRef.current = attaching;
  }, [attaching]);

  useLayoutEffect(() => {
    const el = textareaRef.current;
    if (el) applyComposerHeight(el);
  }, [draft]);

  useEffect(() => {
    const onResize = () => {
      const el = textareaRef.current;
      if (el) applyComposerHeight(el);
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  useLayoutEffect(() => {
    const container = rootRef.current?.clientWidth ?? 0;
    if (container > 0) setPaneContainerWidth(container);
  }, [chatPreview, sidebarWidth, sidebarCollapsed]);

  useEffect(() => {
    const onResize = () => {
      const width = readChatWindowWidth(rootRef.current);
      const container = rootRef.current?.clientWidth ?? 0;
      if (container > 0) setPaneContainerWidth(container);
      if (width >= CHAT_PREVIEW_NARROW_WIDTH) {
        setSidebarCollapsed(false);
      } else if (chatPreviewRef.current) {
        setSidebarCollapsed(true);
      }
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const visiblePaneWidth = clampPreviewPaneWidth(
    paneWidth,
    paneContainerWidth > 0 ? paneContainerWidth : undefined,
    {
      sidebarWidth,
      sidebarCollapsed,
    },
  );

  const previewThreadRef = useRef<string | null | undefined>(undefined);
  useEffect(() => {
    const next = active?.id ?? null;
    const prev = previewThreadRef.current;
    previewThreadRef.current = next;
    // undefined on mount and null before the first thread are not a prior
    // conversation, so they have no preview to close. A real thread id
    // changing, including back to null, still closes the pane.
    if (prev == null || prev === next) return;
    closeChatPreview();
  }, [active?.id]);

  const focusComposer = useCallback(() => {
    const el = textareaRef.current;
    if (!el || el.disabled) return false;
    el.focus();
    const landed = composerFocusLanded(
      document.hasFocus(),
      document.activeElement,
      el,
    );
    if (landed) shortcutFocusPending.current = false;
    return landed;
  }, []);

  const loadThreadContent = useCallback(async (thread: LlmThreadRow | null): Promise<boolean> => {
    const epoch = ++contentEpoch.current;
    if (!thread) {
      if (contentEpoch.current !== epoch) return false;
      setMessages([]);
      setSources([]);
      outputWatchRef.current = noteOutputBaseline(outputWatchRef.current, null, []);
      return true;
    }
    const [msgs, srcs] = await Promise.all([
      invoke<LlmMessageRow[]>("llm_list_messages", { threadId: thread.id }),
      invoke<LlmSourceRow[]>("llm_list_sources", { threadId: thread.id }),
    ]);
    if (contentEpoch.current !== epoch) return false;
    setMessages(msgs);
    setSources(srcs);
    outputWatchRef.current = noteOutputBaseline(
      outputWatchRef.current,
      thread.id,
      outputFileNames(officeCardsByMessage(msgs)),
    );
    return true;
  }, []);

  const refreshActiveModel = useCallback((threadId?: string | null) => {
    const id = (threadId ?? activeIdRef.current ?? "").trim();
    void invoke<string>("llm_active_model", id ? { threadId: id } : {})
      .then((name) => {
        const current = (activeIdRef.current ?? "").trim();
        if (current !== id) return;
        setActiveModel(typeof name === "string" ? name.trim() : "");
      })
      .catch(() => {
        /* keep the last name */
      });
  }, []);

  const refreshThreadList = useCallback(async () => {
    const list = await invoke<LlmThreadRow[]>("llm_list_threads");
    setThreads(list);
    return list;
  }, []);

  const loadThreads = useCallback(async () => {
    const list = await refreshThreadList();
    let current = await invoke<LlmThreadRow | null>("llm_get_active_thread");
    if (!current && list.length > 0) {
      current = await invoke<LlmThreadRow>("llm_set_active_thread", {
        id: list[0].id,
      });
    }
    setActive(current);
    const openedId = current?.id ?? null;
    if (pendingThreadId.current == null || pendingThreadId.current === openedId) {
      activeIdRef.current = openedId;
      refreshActiveModel(openedId);
    }
    await loadThreadContent(current);
    return current?.id ?? null;
  }, [loadThreadContent, refreshActiveModel, refreshThreadList]);

  useEffect(() => {
    const q = listQuery.trim();
    if (!q) {
      setContentHitIds(null);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void invoke<string[]>("llm_search_threads", { query: q })
        .then((ids) => {
          if (!cancelled) setContentHitIds(ids);
        })
        .catch(() => {
          if (!cancelled) setContentHitIds([]);
        });
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [listQuery]);

  const visibleThreads = useMemo(() => {
    const q = listQuery.trim();
    if (!q) return threads;
    const content = new Set(contentHitIds ?? []);
    return threads.filter(
      (t) => matchesListQuery(threadListTitle(t), q) || content.has(t.id),
    );
  }, [threads, listQuery, contentHitIds]);

  const listSearching = listQuery.trim().length > 0 && contentHitIds === null;

  const applySettings = useCallback((s: SettingsData) => {
    if (typeof s.llmMaxContextTokens === "number" && s.llmMaxContextTokens > 0) {
      setMaxContextTokens(s.llmMaxContextTokens);
    }
    const url = typeof s.searxngUrl === "string" ? s.searxngUrl.trim() : "";
    setSearxngUrl(url);
    if (!url) setWebSearch(false);
    if (typeof s.searchMode === "string" && s.searchMode.trim()) {
      setSearchMode(s.searchMode);
    }
  }, []);

  const refreshThinkingBudget = useCallback((threadId?: string | null) => {
    const id = (threadId ?? activeIdRef.current ?? "").trim();
    void invoke<ThinkingBudgetStatus>(
      "llm_thinking_budget",
      id ? { threadId: id } : {},
    )
      .then(setThinkingBudget)
      .catch(() => {
        /* keep the last reading */
      });
  }, []);

  const refreshIndexedFolders = useCallback(async () => {
    try {
      const rows = await invoke<unknown[]>("list_folders");
      if (!Array.isArray(rows)) {
        setIndexedFolderCount(null);
        return;
      }
      setIndexedFolderCount(rows.length);
    } catch {
      setIndexedFolderCount(null);
    }
  }, []);

  const refreshContinue = useCallback(async () => {
    if (indexedFolderCount === 0) {
      setContinueNotes([]);
      setContinueRuns([]);
      return;
    }
    try {
      const [notes, runs] = await Promise.all([
        invoke<ContinueNote[]>("list_notes"),
        invoke<ContinueRoutineRun[]>("routine_pending_runs"),
      ]);
      setContinueNotes(recentNotesForContinue(Array.isArray(notes) ? notes : []));
      setContinueRuns(unreadRoutineRunsForContinue(Array.isArray(runs) ? runs : []));
    } catch {
      setContinueNotes([]);
      setContinueRuns([]);
    }
  }, [indexedFolderCount]);

  const bootstrap = useCallback(async () => {
    if (bootstrappingRef.current) return;
    bootstrappingRef.current = true;
    try {
      await waitReady();
      try {
        const s = await invoke<SettingsData>("get_settings");
        applySettings(s);
      } catch {
        /* keep default */
      }
      const openedThread = await loadThreads();
      refreshThinkingBudget(openedThread);
      await refreshIndexedFolders();
      setError("");
      try {
        const focus = await invoke<boolean>("consume_chat_shortcut_focus");
        if (focus) focusComposer();
      } catch {
        /* the window is already open; the shortcut event focuses too */
      }
    } catch (e) {
      setError(formatInvokeError(e));
    } finally {
      bootstrappingRef.current = false;
    }
  }, [
    applySettings,
    focusComposer,
    loadThreads,
    refreshIndexedFolders,
    refreshThinkingBudget,
  ]);

  useEffect(() => {
    void bootstrap();
  }, [bootstrap]);

  useEffect(() => {
    const win = getCurrentWindow();
    let cancelled = false;
    let unlistenFocus: (() => void) | undefined;
    let unlistenClose: (() => void) | undefined;
    let unlistenReady: (() => void) | undefined;
    let unlistenSettings: (() => void) | undefined;
    void win.onCloseRequested((event) => {
      // Keep Rust's hide-on-close. Without this the webview destroys the
      // window and the close promise rejects.
      event.preventDefault();
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenClose = fn;
    });
    void win
      .onFocusChanged((event) => {
        if (event.payload) {
          const tid = activeIdRef.current;
          if (tid) void clearChatUnreadThread(tid);
        }
        void syncChatViewport();
        if (!event.payload) return;
        const idle =
          !busyRef.current && !ocrBusyRef.current && !attachingRef.current;
        if (!idle) {
          void honorExternalActiveThreadRef.current();
          if (shortcutFocusPending.current) focusComposer();
          return;
        }
        void bootstrap().finally(() => {
          void refreshContinue();
          if (shortcutFocusPending.current) focusComposer();
        });
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenFocus = fn;
      });
    void listen("argos-ready", () => {
      void bootstrap();
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenReady = fn;
    });
    void listen("settings-updated", () => {
      void invoke<SettingsData>("get_settings")
        .then(applySettings)
        .catch(() => {
          /* keep current */
        });
      refreshThinkingBudget();
      refreshActiveModel();
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenSettings = fn;
    });
    let unlistenModel: (() => void) | undefined;
    void listen<string>("llm-model-pinned", (event) => {
      if (event.payload === activeIdRef.current) refreshActiveModel(event.payload);
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenModel = fn;
    });
    let unlistenFolders: (() => void) | undefined;
    void listen("folders-updated", () => {
      void refreshIndexedFolders();
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenFolders = fn;
    });
    let unlistenContinue: Array<() => void> = [];
    for (const eventName of ["routines-updated", "note-updated", "notes-updated"]) {
      void listen(eventName, () => {
        void refreshContinue();
      }).then((fn) => {
        if (cancelled) fn();
        else unlistenContinue.push(fn);
      });
    }
    return () => {
      cancelled = true;
      unlistenFocus?.();
      unlistenClose?.();
      unlistenReady?.();
      unlistenSettings?.();
      unlistenModel?.();
      unlistenFolders?.();
      for (const unlisten of unlistenContinue) unlisten();
    };
  }, [
    applySettings,
    bootstrap,
    focusComposer,
    refreshActiveModel,
    refreshContinue,
    refreshIndexedFolders,
    refreshThinkingBudget,
    syncChatViewport,
  ]);

  useEffect(() => {
    void syncChatViewport();
  }, [active?.id, syncChatViewport]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let unlistenShown: (() => void) | undefined;
    void listen<{ threadId?: string }>("chat-shortcut-open", (event) => {
      openFromShortcutRef.current(event.payload?.threadId ?? "");
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    void listen("chat-window-shown", () => {
      const idle =
        !busyRef.current && !ocrBusyRef.current && !attachingRef.current;
      if (!idle) void honorExternalActiveThreadRef.current();
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenShown = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
      unlistenShown?.();
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlistenDelta: (() => void) | undefined;
    let unlistenError: (() => void) | undefined;
    let unlistenSources: (() => void) | undefined;
    let unlistenOcr: (() => void) | undefined;
    let unlistenRoutineChat: (() => void) | undefined;
    void listen<LlmChatDelta>("llm-chat-delta", (event) => {
      const current = liveRef.current;
      if (!current || event.payload.threadId !== current.threadId) return;
      const next = applyChatDelta(current, event.payload);
      lastProgressAtRef.current = Date.now();
      setStalled(false);
      if (next === current) return;
      liveRef.current = next;
      liveBatcherRef.current?.onDelta(event.payload.kind);
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenDelta = fn;
    });
    void listen<{ threadId: string; message: string }>("llm-chat-error", (event) => {
      liveBatcherRef.current?.flush();
      const tid = event.payload.threadId;
      const generating = liveRef.current?.threadId;
      if (generating && tid !== generating) return;
      if (!generating && tid !== activeIdRef.current) return;
      if (activeIdRef.current === tid) {
        setError(event.payload.message);
        return;
      }
      const prev = heldBanners.current.get(tid);
      heldBanners.current.set(tid, {
        error: event.payload.message,
        notice: prev?.notice ?? "",
        restoreDraft: prev?.restoreDraft ?? null,
        retryPrompt: prev?.retryPrompt ?? (generationPromptRef.current || null),
      });
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenError = fn;
    });
    void listen<{ threadId: string }>("llm-sources-updated", (event) => {
      const tid = event.payload.threadId;
      if (busyRef.current || ocrBusyRef.current || attachingRef.current) {
        void refreshThreadList().catch(() => {
          /* keep the conversations already listed */
        });
        if (tid === activeIdRef.current) {
          void invoke<LlmSourceRow[]>("llm_list_sources", { threadId: tid })
            .then((rows) => {
              if (activeIdRef.current !== tid) return;
              setSources(rows);
            })
            .catch((e) => {
              if (activeIdRef.current === tid) setError(formatInvokeError(e));
            });
        }
        return;
      }
      const prev = activeIdRef.current;
      void loadThreads()
        .then(() => {
          if (tid !== prev) {
            setDraft("");
            liveBatcherRef.current?.flush();
            liveRef.current = null;
            setLive(null);
            liveBatcherRef.current?.reset();
            setError("");
          }
        })
        .catch((e) => setError(formatInvokeError(e)));
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenSources = fn;
    });
    void listen<{ threadId: string; active: boolean }>("llm-ocr-status", (event) => {
      setOcrBusy(event.payload.active);
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenOcr = fn;
    });
    void listen<{ threadId?: string }>("llm-chat-thread-updated", (event) => {
      const tid = (event.payload?.threadId ?? "").trim();
      void invoke<LlmThreadRow[]>("llm_list_threads")
        .then((list) => {
          if (cancelled) return;
          setThreads(list);
          const viewing = activeIdRef.current;
          if (!tid || viewing !== tid) return;
          if (busyRef.current || liveRef.current) return;
          const thread = list.find((row) => row.id === tid);
          if (!thread) return;
          setActive((current) => (current?.id === tid ? { ...current, ...thread } : current));
          return loadThreadContent(thread);
        })
        .catch(() => {
          /* keep the current conversation */
        });
    }).then((fn) => {
      if (cancelled) fn();
      else unlistenRoutineChat = fn;
    });
    return () => {
      cancelled = true;
      liveBatcherRef.current?.flush();
      unlistenDelta?.();
      unlistenError?.();
      unlistenSources?.();
      unlistenOcr?.();
      unlistenRoutineChat?.();
    };
  }, [loadThreadContent, loadThreads, refreshThreadList]);

  useEffect(() => {
    const batcher = createLiveStreamBatcher({
      publish: () => setLive(liveRef.current),
    });
    liveBatcherRef.current = batcher;
    return () => {
      batcher.dispose();
      if (liveBatcherRef.current === batcher) liveBatcherRef.current = null;
    };
  }, []);

  const viewingLive = live && active?.id === live.threadId ? live : null;
  const stream = viewingLive?.stream ?? "";
  const instructions = viewingLive?.instructions ?? [];
  const liveTail = viewingLive
    ? planLiveTail(
        messages,
        generationMessageIds.current,
        instructions,
        stream,
        generationPromptRef.current,
      )
    : [];
  const streamNotice = stream
    ? foreignReplyNotice(foreignNoticeText(recentUserText(messages), stream))
    : null;
  const thinking = viewingLive?.thinking ?? "";
  const toolHint = viewingLive?.toolHint ?? "";
  const status = viewingLive?.status ?? "";
  const liveSteps = viewingLive?.steps ?? [];
  const subagentWorking = isSubagentWorking({ toolHint, status });
  const liveStepCounts = countLiveSteps(liveSteps);
  const activityLabel = liveActivityLabel({ thinking, toolHint, steps: liveSteps });
  const showLive =
    !!viewingLive &&
    (busy ||
      stream.length > 0 ||
      instructions.length > 0 ||
      thinking.length > 0 ||
      toolHint.length > 0 ||
      status.length > 0 ||
      liveSteps.length > 0);
  showLiveRef.current = showLive;
  useEffect(() => {
    if (messages.length > 0 || showLive) return;
    void refreshContinue();
  }, [messages.length, refreshContinue, showLive]);
  useEffect(() => {
    if (showLive) return;
    listRef.current?.classList.remove("chat-log-no-anchor");
  }, [showLive]);
  useEffect(() => {
    if (!busy) {
      setStalled(false);
      return;
    }
    const timer = window.setInterval(() => {
      const liveNow = liveRef.current;
      const statusNow = liveNow?.status ?? "";
      const subagentNow = isSubagentWorking({
        toolHint: liveNow?.toolHint ?? "",
        status: statusNow,
      });
      if (subagentNow || statusNow.trim()) {
        lastProgressAtRef.current = Date.now();
        setStalled(false);
        return;
      }
      if (Date.now() - lastProgressAtRef.current >= CHAT_STALL_MS) {
        setStalled(true);
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [busy]);
  useEffect(() => {
    if (!busy) return;
    const threadId = live?.threadId;
    if (!threadId || active?.id !== threadId) return;
    let bucket = searchSeenRef.current.get(threadId);
    if (!bucket) {
      bucket = new Map();
      searchSeenRef.current.set(threadId, bucket);
    }
    for (const source of sources) {
      if (source.threadId !== threadId) continue;
      if (!isDiscoveredSearchSource(source)) continue;
      if ((source.citedAssistantMessageId ?? "").trim()) continue;
      bucket.set(source.id, source);
    }
  }, [active?.id, busy, live?.threadId, sources]);
  const officeCards = useMemo(() => officeCardsByMessage(messages), [messages]);
  const timelineItems = useMemo(() => {
    const threadId = active?.id;
    if (!threadId) return [];
    return timelineEntries(messages.filter((message) => message.threadId === threadId));
  }, [active?.id, messages]);
  useEffect(() => {
    const threadId = active?.id ?? null;
    if (!threadId) return;
    if (messages.some((message) => message.threadId !== threadId)) return;
    const names = outputFileNames(officeCards);
    const next = takeFreshOutputNames(outputWatchRef.current, threadId, names);
    outputWatchRef.current = next.watch;
    if (next.fresh.length === 0) return;
    const latest = next.fresh[next.fresh.length - 1];
    if (!latest) return;
    const file = findOutputFile(officeCards, latest);
    if (!file) return;
    // Read the width before the update. The open pane is read from `current`,
    // not a render-time ref, so a narrow window still replaces a timeline.
    const wideEnough = shouldAutoOpenPreview(readChatWindowWidth(rootRef.current));
    setChatPreview((current) => {
      if (current?.kind === "source") return current;
      if (!wideEnough && current?.kind !== "timeline") return current;
      return { kind: "output", file };
    });
  }, [active?.id, messages, officeCards]);
  const noteLinks = useMemo(() => noteLinksByMessage(messages), [messages]);
  const transcript = useMemo(() => layoutTranscript(messages), [messages]);
  const renderedMessageIds = useMemo(() => {
    const ids = new Set<string>();
    for (const item of transcript) {
      if (item.kind === "message") ids.add(item.message.id);
    }
    return ids;
  }, [transcript]);
  const lastAnswerId = useMemo(() => {
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index];
      if (
        message.role === "assistant" &&
        message.kind !== "notice" &&
        message.kind !== "quick" &&
        message.kind !== "routine"
      ) {
        return message.id;
      }
    }
    return "";
  }, [messages]);
  const rememberedSearchIds = useMemo(() => {
    const ids = new Set<string>();
    for (const rows of Object.values(searchMemory)) {
      for (const row of rows) ids.add(row.id);
    }
    return ids;
  }, [searchMemory]);
  const generatingThreadId = busy ? (live?.threadId ?? null) : null;
  const onGeneratingThread = !!generatingThreadId && active?.id === generatingThreadId;
  const inputLocked = shortcutInputLocked(attaching, onGeneratingThread);
  useEffect(() => {
    if (inputLocked || !shortcutFocusPending.current) return;
    focusComposer();
  }, [inputLocked, focusComposer]);

  const noteProgrammaticScroll = useCallback(() => {
    programmaticScroll.current = true;
    queueMicrotask(() => {
      programmaticScroll.current = false;
    });
  }, []);

  const pinLogToBottom = useCallback(() => {
    const el = listRef.current;
    if (!el || !followRef.current) return;
    noteProgrammaticScroll();
    el.scrollTop = el.scrollHeight;
    scrollAnchor.current = el.scrollTop;
    wasAtBottomRef.current = true;
  }, [noteProgrammaticScroll]);

  const releaseDetailsHold = useCallback(() => {
    if (!detailsHoldRef.current) return;
    detailsHoldRef.current = false;
    listRef.current?.classList.remove("chat-log-no-anchor");
    setDetailsHold(false);
  }, []);

  const pauseFollow = useCallback(() => {
    if (!followRef.current) return;
    followRef.current = false;
    wasAtBottomRef.current = false;
    // Class is applied before the browser clamps or anchors this frame.
    detailsHoldRef.current = true;
    if (showLiveRef.current) listRef.current?.classList.add("chat-log-no-anchor");
    setDetailsHold(true);
    setFollowBottom(false);
  }, []);

  const scrollLog = useCallback((layout = false) => {
    const el = listRef.current;
    const key = messageListKey(messagesRef.current.map((m) => m.id));
    const listChanged = key !== seenMessageKeyRef.current;
    seenMessageKeyRef.current = key;
    if (!el || !followRef.current) return;
    // Layout runs after the DOM has already grown, so the pre-growth flag is the one that matters.
    const atBottom = layout
      ? wasAtBottomRef.current
      : isAtBottom(el.scrollTop, el.scrollHeight, el.clientHeight);
    if (
      !shouldFollowScrollToBottom({
        live: showLiveRef.current && !layout,
        listChanged,
        atBottom,
      })
    ) {
      return;
    }
    pinLogToBottom();
  }, [pinLogToBottom]);

  const scrollAfterLayout = useCallback(() => {
    scrollLog(true);
  }, [scrollLog]);

  const setLiveMessageEl = useCallback((node: HTMLElement | null) => {
    const observer = logObserverRef.current;
    const prev = liveMessageRef.current;
    if (prev && prev !== node && observer) observer.unobserve(prev);
    liveMessageRef.current = node;
    // The article often mounts after the observer. Snapshot its height now, then
    // keep watching it: a short log stretches `.chat-log-content`, so token growth
    // does not resize that box and would otherwise leave this height stale.
    liveHeightRef.current = node?.offsetHeight ?? 0;
    if (node && observer) observer.observe(node);
  }, []);

  useEffect(() => {
    const log = listRef.current;
    if (!log) return;
    const outsideLiveDetails = (details: Element | null) => {
      if (!(details instanceof HTMLDetailsElement)) return false;
      const live = liveMessageRef.current;
      return !live || !live.contains(details);
    };
    // Click is synchronous, before the section or details box grows. Toggle is
    // the keyboard path for <details>. Section buttons fire click for pointer
    // and keyboard. Either must pause before ResizeObserver can pin.
    const onClick = (event: MouseEvent) => {
      if (!showLiveRef.current || !followRef.current) return;
      const target = event.target;
      if (!(target instanceof Element)) return;
      const summary = target.closest("summary");
      if (!summary || !outsideLiveDetails(summary.closest("details"))) return;
      pauseFollow();
    };
    const onToggle = (event: Event) => {
      if (!showLiveRef.current || !followRef.current) return;
      const details = event.target;
      if (!(details instanceof Element) || !outsideLiveDetails(details)) return;
      pauseFollow();
    };
    log.addEventListener("click", onClick);
    log.addEventListener("toggle", onToggle, true);
    return () => {
      log.removeEventListener("click", onClick);
      log.removeEventListener("toggle", onToggle, true);
    };
  }, [pauseFollow]);

  useEffect(() => {
    const content = logContentRef.current;
    const log = listRef.current;
    if (!content || !log || typeof ResizeObserver === "undefined") return;
    let lastContentHeight = content.offsetHeight;
    let lastClientHeight = log.clientHeight;
    let lastClientWidth = log.clientWidth;
    let lastScrollHeight = log.scrollHeight;
    const observer = new ResizeObserver(() => {
      const contentHeight = content.offsetHeight;
      const clientHeight = log.clientHeight;
      const clientWidth = log.clientWidth;
      const scrollHeight = log.scrollHeight;
      const contentGrew = contentHeight > lastContentHeight;
      const scrollGrew = scrollHeight > lastScrollHeight;
      const widthChanged = clientWidth !== lastClientWidth;
      const viewportChanged = clientHeight !== lastClientHeight;
      const viewportShrank = clientHeight < lastClientHeight;
      const wasGeoBottom = isAtBottom(log.scrollTop, lastScrollHeight, lastClientHeight);
      const liveEl = liveMessageRef.current;
      const liveHeight = liveEl?.offsetHeight ?? 0;
      const liveGrew = liveEl != null && liveHeight > liveHeightRef.current;
      lastContentHeight = contentHeight;
      lastClientHeight = clientHeight;
      lastClientWidth = clientWidth;
      lastScrollHeight = scrollHeight;
      liveHeightRef.current = liveHeight;
      if (showLiveRef.current) {
        if (!followRef.current) return;
        // Details outside the live message pause in the click/toggle handler.
        // Diagram layout and width reflow stay pinned while the user is following.
        if (
          wasAtBottomRef.current &&
          (liveGrew || contentGrew || scrollGrew || widthChanged)
        ) {
          pinLogToBottom();
          return;
        }
        if (viewportShrank && wasGeoBottom) pinLogToBottom();
        return;
      }
      if (!followRef.current) return;
      if (wasGeoBottom && (widthChanged || viewportChanged)) {
        pinLogToBottom();
        return;
      }
      if (contentGrew || scrollGrew) {
        wasAtBottomRef.current = isAtBottom(log.scrollTop, scrollHeight, clientHeight);
      }
    });
    logObserverRef.current = observer;
    observer.observe(content);
    observer.observe(log);
    if (liveMessageRef.current) observer.observe(liveMessageRef.current);
    return () => {
      observer.disconnect();
      if (logObserverRef.current === observer) logObserverRef.current = null;
    };
  }, [pauseFollow, pinLogToBottom, scrollLog]);

  const userScrollActive = useCallback(() => {
    return scrollbarPointerRef.current || performance.now() < userScrollUntilRef.current;
  }, []);

  const noteUserScroll = useCallback((event: ReactSyntheticEvent) => {
    if (event.type === "pointerdown") {
      if (event.target !== event.currentTarget) return;
      scrollbarPointerRef.current = true;
    } else if (event.type === "pointerup" || event.type === "pointercancel") {
      const wasScrollbar = scrollbarPointerRef.current;
      scrollbarPointerRef.current = false;
      if (!wasScrollbar) return;
    } else if (event.type === "pointermove") {
      if (!scrollbarPointerRef.current) return;
    } else if (event.type === "touchmove") {
      const target = event.target;
      if (target instanceof Element && target.closest("summary")) return;
    } else if (event.type === "keydown") {
      const key = (event as ReactKeyboardEvent).key;
      if (!SCROLL_KEYS.has(key)) return;
    }
    userScrollUntilRef.current = performance.now() + USER_SCROLL_TAIL_MS;
  }, []);

  const onLogScroll = useCallback(() => {
    const el = listRef.current;
    if (!el || programmaticScroll.current) return;
    const atBottom = isAtBottom(el.scrollTop, el.scrollHeight, el.clientHeight);
    // A details close clamps onto the bottom, and later growth can anchor there.
    // Neither is a user scroll, so they must not resume following.
    if (detailsHoldRef.current && !(userScrollActive() && atBottom)) {
      scrollAnchor.current = el.scrollTop;
      wasAtBottomRef.current = false;
      return;
    }
    const next = followAfterUserScroll({
      follow: followRef.current,
      scrollTop: el.scrollTop,
      anchor: scrollAnchor.current,
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
    });
    scrollAnchor.current = next.anchor;
    wasAtBottomRef.current = atBottom;
    if (next.follow) releaseDetailsHold();
    if (followRef.current === next.follow) return;
    followRef.current = next.follow;
    setFollowBottom(next.follow);
  }, [releaseDetailsHold, userScrollActive]);

  function pinFollow() {
    followRef.current = true;
    releaseDetailsHold();
    setFollowBottom(true);
  }

  function jumpToLatest() {
    pinFollow();
    const el = listRef.current;
    if (!el) return;
    noteProgrammaticScroll();
    el.scrollTop = el.scrollHeight;
    scrollAnchor.current = el.scrollTop;
    wasAtBottomRef.current = true;
  }

  useEffect(() => {
    scrollLog();
  }, [messages, stream, thinking, toolHint, liveSteps.length, showLive, scrollLog]);

  const indexSearch = active?.searchEnabled !== false;
  const meter = useChatContextMeter({
    threadId: active?.id ?? "",
    noteId: active?.noteId ?? "",
    pathPrefix: active?.pathPrefix ?? "",
    draft,
    webSearch: webSearch && !!searxngUrl,
    searchEnabled: indexSearch,
    maxContextTokens,
    searchMode,
    messages,
    sources,
  });

  const pendingSources = useMemo(
    () => sources.filter(isPendingSource),
    [sources],
  );

  const liveCites = useMemo(() => {
    const ready = pendingSources.filter((s) => !ocrIncomplete(s));
    const tools = sources.filter(isUncitedToolSource);
    return [...ready, ...tools];
  }, [pendingSources, sources]);

  const pendingGroups = useMemo(
    () => groupSources(pendingSources),
    [pendingSources],
  );

  const liveSearchPlan = useMemo(
    () => planSearchBadges(liveCites, { streaming: true }),
    [liveCites],
  );

  const liveVisibleGroups = useMemo(
    () => groupSources(liveSearchPlan.visible),
    [liveSearchPlan],
  );

  const liveCollapsedGroups = useMemo(
    () => groupSources(liveSearchPlan.collapsed),
    [liveSearchPlan],
  );

  const liveCiteInfo = useMemo(
    () => openableCitesFromGroups(groupSources(liveCites)),
    [liveCites],
  );

  const nearBudget = meter.warn;
  const blocked = busy || ocrBusy || attaching;

  async function selectThread(id: string) {
    // Generation keeps running. OCR and attach still belong to the open thread.
    if (ocrBusy || attaching || !id) return;
    if (id === activeIdRef.current) {
      if (unreadThreadSet.has(id)) {
        void clearChatUnreadThread(id);
        void reportChatViewport(id);
      }
      return;
    }
    liveBatcherRef.current?.flush();
    const prev = activeIdRef.current;
    pendingThreadId.current = id;
    activeIdRef.current = id;
    void clearChatUnreadThread(id);
    void reportChatViewport(id);
    pinFollow();
    try {
      const t = await invoke<LlmThreadRow>("llm_set_active_thread", { id });
      if (activeIdRef.current !== id) {
        if (pendingThreadId.current === id) pendingThreadId.current = null;
        return;
      }
      closeChatPreview();
      setActive(t);
      setThreads((prev) =>
        prev.some((row) => row.id === t.id)
          ? prev.map((row) => (row.id === t.id ? { ...row, ...t } : row))
          : [t, ...prev],
      );
      pendingThreadId.current = null;
      refreshThinkingBudget(id);
      refreshActiveModel(id);
      const applied = await loadThreadContent(t);
      if (activeIdRef.current !== id) return;
      const held = heldBanners.current.get(id) ?? null;
      if (held) heldBanners.current.delete(id);
      if (!applied && !held) return;
      if (held) {
        setError(held.error);
        setChatNotice(held.notice);
        setRetryPrompt(held.retryPrompt ?? "");
        if (held.restoreDraft) setDraft(held.restoreDraft);
        return;
      }
      setError("");
      setChatNotice("");
      setRetryPrompt("");
    } catch (e) {
      if (activeIdRef.current === id) {
        activeIdRef.current = prev;
        pendingThreadId.current = null;
        setError(formatInvokeError(e));
      } else if (pendingThreadId.current === id) {
        pendingThreadId.current = null;
      }
    }
  }

  selectThreadRef.current = selectThread;
  honorExternalActiveThreadRef.current = async () => {
    try {
      await refreshThreadList();
      const current = await invoke<LlmThreadRow | null>("llm_get_active_thread");
      const id = current?.id?.trim() ?? "";
      if (!id || id === activeIdRef.current) return;
      await selectThreadRef.current(id);
    } catch {
      /* keep the conversation already on screen */
    }
  };

  async function createThread() {
    if (blocked) return;
    try {
      const t = await invoke<LlmThreadRow>("llm_create_thread", { title: "" });
      closeChatPreview();
      outputWatchRef.current = primeOutputWatch(t.id, []);
      setThreads((prev) => [t, ...prev.filter((x) => x.id !== t.id)]);
      contentEpoch.current += 1;
      setActive(t);
      activeIdRef.current = t.id;
      refreshActiveModel(t.id);
      setMessages([]);
      setSources([]);
      liveBatcherRef.current?.flush();
      liveRef.current = null;
      setLive(null);
      liveBatcherRef.current?.reset();
      pinFollow();
      setError("");
      setChatNotice("");
      setRetryPrompt("");
      textareaRef.current?.focus();
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  openFromShortcutRef.current = (threadId: string) => {
    shortcutFocusPending.current = true;
    void invoke("consume_chat_shortcut_focus").catch(() => {
      /* a later focus of this window can still place the caret */
    });
    void (async () => {
      const plan = planChatShortcut({
        threadId,
        activeId: activeIdRef.current,
        knownThreadIds: threadsRef.current.map((t) => t.id),
      });
      try {
        if (plan.action === "select") await selectThread(plan.threadId);
        else if (plan.action === "reload") await loadThreads();
        else if (plan.action === "create") await createThread();
      } catch (e) {
        setError(formatInvokeError(e));
      }
      if (!focusComposer()) {
        requestAnimationFrame(() => {
          if (!focusComposer()) window.setTimeout(() => focusComposer(), 50);
        });
      }
    })();
  };

  async function deleteThread(thread: LlmThreadRow) {
    if (blocked) return;
    const ok = await confirm({
      title: "会話を削除",
      target: threadListTitle(thread),
      message:
        "この会話と、添付ファイルの作業コピーを削除します。\n原本ファイルは変わりません。",
      confirmLabel: "削除",
      destructive: true,
    });
    if (!ok) return;
    // Generation can start from outside this window while the dialog is open.
    if (busyRef.current || ocrBusyRef.current || attachingRef.current) {
      setError("処理中のため、会話を削除しませんでした。");
      return;
    }
    const id = thread.id;
    try {
      await invoke("llm_delete_thread", { id });
      if (liveRef.current?.threadId === id) {
        liveBatcherRef.current?.flush();
        liveRef.current = null;
        setLive(null);
        liveBatcherRef.current?.reset();
      }
      heldBanners.current.delete(id);
      await loadThreads();
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function commitRename(id: string) {
    const title = renameDraft.trim();
    setRenamingId(null);
    try {
      const t = await invoke<LlmThreadRow>("llm_rename_thread", { id, title });
      setThreads((prev) => prev.map((x) => (x.id === id ? t : x)));
      if (active?.id === id) setActive(t);
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  const applyThreadScope = useCallback((t: LlmThreadRow) => {
    setThreads((prev) => prev.map((x) => (x.id === t.id ? t : x)));
    setActive((prev) => (prev?.id === t.id ? t : prev));
  }, []);

  const applyThreadNote = useCallback((t: LlmThreadRow) => {
    setThreads((prev) => prev.map((x) => (x.id === t.id ? { ...x, ...t } : x)));
    setActive((prev) => (prev?.id === t.id ? { ...prev, ...t } : prev));
  }, []);

  async function toggleIndexSearch() {
    if (busy || !active) return;
    const id = active.id;
    const next = active.searchEnabled === false;
    try {
      const t = await invoke<LlmThreadRow>("llm_set_thread_search", {
        id,
        searchEnabled: next,
      });
      setThreads((prev) => prev.map((x) => (x.id === t.id ? t : x)));
      setActive((prev) => (prev?.id === t.id ? t : prev));
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function summarizeToNote(throughMessageId: string, noteId: "new" | string) {
    if (!active || summarizing) return;
    setSummarizing(true);
    setError("");
    setChatNotice("会話を要約しています…");
    try {
      const result = await invoke<{ note: { id: string; title: string } }>(
        "summarize_chat_to_note",
        {
          threadId: active.id,
          noteId: noteId === "new" ? "new" : noteId,
          throughMessageId,
        },
      );
      setChatNotice(
        `ノート『${result.note.title.trim() || "無題のノート"}』に要約を書きました`,
        result.note.id,
      );
    } catch (e) {
      const message = formatInvokeError(e);
      if (message.includes("要約を中断しました")) {
        setError("");
        setChatNotice("要約を中断しました。");
      } else {
        setChatNotice("");
        setError(message);
      }
    } finally {
      setSummarizing(false);
    }
  }

  async function continueWithNote(note: ContinueNote) {
    try {
      let thread = active;
      if (!thread) {
        thread = await invoke<LlmThreadRow>("llm_create_thread", { title: "" });
        outputWatchRef.current = primeOutputWatch(thread.id, []);
        setActive(thread);
        activeIdRef.current = thread.id;
        const created = thread;
        setThreads((prev) => [created, ...prev.filter((item) => item.id !== created.id)]);
      }
      const bound = await invoke<LlmThreadRow>("llm_set_thread_note", {
        id: thread.id,
        noteId: note.id,
      });
      applyThreadNote(bound);
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function openContinueRun(run: ContinueRoutineRun) {
    try {
      await invoke("routine_request_focus", { routineId: run.routineId, runId: run.id });
      await invoke("show_routines_window");
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function openNote(noteId: string) {
    const id = noteIdFromArgosHref(`argos://note/${noteId}`);
    if (!id) return;
    try {
      await invoke("set_active_note", { id });
      await invoke("show_notes_window");
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function openSavedFile(name: string) {
    try {
      await invoke("open_output_file", { name });
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function openOutputFolder() {
    try {
      await invoke("open_output_folder");
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  function closeChatPreview() {
    setChatPreview(null);
    setSidebarCollapsed(false);
  }

  function openChatPreview(item: ChatPreviewItem, manual: boolean) {
    if (sidebarCollapseForOpen(readChatWindowWidth(rootRef.current), manual)) {
      setSidebarCollapsed(true);
    }
    setChatPreview(item);
  }

  function sourcePreviewTarget(s: LlmSourceRow): PreviewTarget {
    return {
      origin: "chat",
      path: s.path,
      paragraphId: s.paragraphId,
      query: s.query,
      title: imageGroupKey(s) ? fileLabel(s) : s.title,
      fallbackBody: s.body,
      kind: s.kind,
      sourceId: s.id,
      source: isRemoteSource(s) ? "remote" : undefined,
    };
  }

  function toggleTimeline() {
    if (!active) return;
    if (chatPreview?.kind === "timeline") {
      closeChatPreview();
      return;
    }
    openChatPreview({ kind: "timeline" }, true);
  }

  function onTimelineJump(messageId: string) {
    jumpToTimelineMessage({
      root: listRef.current,
      messageId,
      pauseFollow: () => {
        pauseFollow();
        noteProgrammaticScroll();
      },
      highlight: flashTimelineHit,
    });
  }

  function openSnippetInPane(snippet: ChatSnippet) {
    openChatPreview({ kind: "snippet", snippet }, true);
  }

  async function openPreviewItem(item: ChatPreviewItem) {
    if (item.kind === "timeline" || item.kind === "snippet") return;
    if (item.kind === "output") {
      await openSavedFile(item.file.name);
      return;
    }
    try {
      const mail = outlookOpenPath(item.target.path);
      let path = mail ?? item.target.path;
      const sourceId = (item.target.sourceId ?? "").trim();
      if (!mail && sourceId) {
        path = await invoke<string>("llm_attached_file_path", { id: sourceId });
      }
      await invoke("open_hit", { path });
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function openSource(s: LlmSourceRow) {
    const path = s.path.trim();
    if (!path) return;
    try {
      if (isNoteSource(s)) {
        const id = noteIdOf(s);
        if (!id) return;
        await invoke("set_active_note", { id });
        await invoke("show_notes_window");
        return;
      }
      if (isWebSource(s)) {
        await invoke("open_web_url", { url: path });
        return;
      }
      openChatPreview({ kind: "source", target: sourcePreviewTarget(s) }, true);
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function removeSource(id: string) {
    const seed = sources.find((s) => s.id === id);
    const key = seed ? imageGroupKey(seed) : null;
    const removedIds = new Set(
      key
        ? sources.filter((s) => imageGroupKey(s) === key).map((s) => s.id)
        : [id],
    );
    try {
      await invoke("llm_remove_source", { id });
      setSources((prev) =>
        key
          ? prev.filter((s) => imageGroupKey(s) !== key)
          : prev.filter((s) => s.id !== id),
      );
      const shown =
        chatPreview?.kind === "source" ? (chatPreview.target.sourceId ?? "").trim() : "";
      if (shown && removedIds.has(shown)) closeChatPreview();
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function toggleSourceGrain(s: LlmSourceRow) {
    if (blocked || !sourceCanExpand(s)) return;
    setError("");
    setChatNotice("");
    try {
      if (isFileGrain(s)) {
        const result = await invoke<LlmGrainResult>("llm_set_source_grain", {
          id: s.id,
          grain: "unit",
        });
        setSources(result.sources);
        return;
      }
      const shownThreadId = activeIdRef.current;
      // Reject a missing or oversized file before asking.
      await invoke<LlmFilePreview>("llm_preview_source_file", {
        id: s.id,
      });
      const measured = await invoke<LlmFileGrainMeter>("llm_file_grain_meter", {
        threadId: active?.id || s.threadId,
        sourceId: s.id,
        draft,
        webSearch: webSearch && !!searxngUrl,
      });
      if (measured.bodyTrimmed) {
        const ok = await confirm({
          title: "全文を読み込む",
          target: fileLabel(s),
          message: fileGrainConfirmMessage(measured.tokens, maxContextTokens),
          confirmLabel: "読み込む",
        });
        // A shortcut can switch threads while the dialog is open.
        if (!ok || activeIdRef.current !== shownThreadId) return;
      }
      const result = await invoke<LlmGrainResult>("llm_set_source_grain", {
        id: s.id,
        grain: "file",
      });
      setSources(result.sources);
      if (result.removed > 0) {
        setChatNotice(
          result.removed === 1
            ? "同じファイルの他の段落を外して全文にしました。"
            : `同じファイルの段落 ${result.removed} 件を外して全文にしました。`,
        );
      }
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  function applyTemplate(text: string) {
    setDraft(text);
    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (!el) return;
      el.focus();
      el.selectionStart = el.selectionEnd = text.length;
    });
  }

  const attachFiles = useCallback(async (paths: string[]) => {
    const cleaned = paths.map((p) => p.trim()).filter(Boolean);
    if (
      !cleaned.length ||
      busyRef.current ||
      ocrBusyRef.current ||
      attachingRef.current
    ) {
      return;
    }
    setError("");
    setChatNotice("");
    setAttaching(true);
    const previousId = activeIdRef.current;
    try {
      const result = await invoke<LlmAttachFilesResult>("llm_attach_files", {
        paths: cleaned,
        threadId: previousId ?? undefined,
      });
      if (!previousId || result.createdThread) {
        outputWatchRef.current = primeOutputWatch(result.thread.id, []);
      }
      setActive(result.thread);
      activeIdRef.current = result.thread.id;
      setThreads((prev) => {
        const rest = prev.filter((x) => x.id !== result.thread.id);
        return [result.thread, ...rest];
      });
      setSources(result.sources);
      const follow = attachFollowup(result);
      if (follow.error) setError(follow.error);
      if (follow.notice) setChatNotice(follow.notice);
    } catch (e) {
      setError(formatInvokeError(e));
    } finally {
      setAttaching(false);
    }
  }, []);

  const pasteClipboardImage = useCallback(
    async (event: ReactClipboardEvent<HTMLTextAreaElement>) => {
      const decision = chooseClipboardPaste(event.clipboardData);
      if (decision.kind !== "image") return;
      event.preventDefault();
      const blocked = pasteBlockedMessage(
        busyRef.current,
        ocrBusyRef.current || attachingRef.current,
      );
      if (blocked) {
        setChatNotice("");
        setError(blocked);
        return;
      }
      setError("");
      setChatNotice("");
      setAttaching(true);
      const problems: string[] = [];
      let last: LlmAttachFilesResult | null = null;
      const startedWithoutThread = activeIdRef.current == null;
      let threadId = activeIdRef.current ?? undefined;
      try {
        for (const image of decision.files) {
          const typeError = pastedImageTypeError(image.type);
          if (typeError) {
            problems.push(typeError);
            continue;
          }
          const sizeError = pastedImageSizeError(image.size);
          if (sizeError) {
            problems.push(sizeError);
            continue;
          }
          const bytes = new Uint8Array(await image.arrayBuffer());
          const readError = pastedImageSizeError(bytes.byteLength);
          if (readError) {
            problems.push(readError);
            continue;
          }
          const result = await invoke<LlmAttachFilesResult>("llm_attach_pasted_image", {
            dataBase64: bytesToBase64(bytes),
            mime: image.type,
            threadId,
          });
          last = result;
          threadId = result.thread.id;
          for (const item of result.errors) {
            if (item.message.trim()) problems.push(item.message);
          }
        }
      } catch (e) {
        problems.push(formatInvokeError(e));
      } finally {
        const attached = last;
        if (attached) {
          if (startedWithoutThread || attached.createdThread) {
            outputWatchRef.current = primeOutputWatch(attached.thread.id, []);
          }
          setActive(attached.thread);
          activeIdRef.current = attached.thread.id;
          setThreads((prev) => {
            const rest = prev.filter((item) => item.id !== attached.thread.id);
            return [attached.thread, ...rest];
          });
          setSources(attached.sources);
          const follow = attachFollowup({ ...attached, errors: [] });
          if (follow.notice) setChatNotice(follow.notice);
        }
        if (problems.length) setError(problems.join("\n"));
        setAttaching(false);
      }
    },
    [],
  );

  async function pickFiles() {
    if (blocked) return;
    const selected = await openDialog({
      multiple: true,
      title: "会話に添付するファイル",
      filters: [{ name: "文書と画像", extensions: ATTACH_EXTENSIONS }],
    });
    if (!selected) return;
    const paths = Array.isArray(selected) ? selected : [selected];
    await attachFiles(paths);
  }

  async function retryOcr(id: string) {
    setError("");
    try {
      const srcs = await invoke<LlmSourceRow[]>("llm_retry_ocr", { id });
      setSources(srcs);
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type === "enter" || event.payload.type === "over") {
          if (!busyRef.current && !ocrBusyRef.current && !attachingRef.current) setDropActive(true);
          return;
        }
        setDropActive(false);
        if (event.payload.type !== "drop") return;
        if (busyRef.current || ocrBusyRef.current || attachingRef.current) return;
        const paths = event.payload.paths ?? [];
        if (paths.length) void attachFiles(paths);
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [attachFiles]);

  function rememberSearchHits(threadId: string, msgs: LlmMessageRow[]) {
    const bucket = searchSeenRef.current.get(threadId);
    const snap = bucket ? [...bucket.values()] : [];
    searchSeenRef.current.delete(threadId);
    const user = [...msgs].reverse().find((row) => row.role === "user");
    if (!user || snap.length === 0) return;
    setSearchMemory((prev) => ({ ...prev, [user.id]: snap }));
  }

  function publishBanner(threadId: string, banner: ThreadBanner) {
    if (activeIdRef.current === threadId) {
      heldBanners.current.delete(threadId);
      setError(banner.error);
      setChatNotice(banner.notice);
      setRetryPrompt(banner.retryPrompt ?? "");
      if (banner.restoreDraft) setDraft(banner.restoreDraft);
      return;
    }
    if (banner.error || banner.notice || banner.restoreDraft || banner.retryPrompt) {
      heldBanners.current.set(threadId, banner);
    } else {
      heldBanners.current.delete(threadId);
    }
  }

  async function copyMessage(text: string) {
    try {
      await writeText(text);
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function send(raw?: string, source: "draft" | "resend" = "draft") {
    const text = (source === "draft" ? draft : (raw ?? "")).trim();
    if (!text) return;
    if (shouldSteer(onGeneratingThread, source)) {
      const threadId = active?.id;
      if (!threadId) return;
      setDraft("");
      const current = liveRef.current;
      if (current && current.threadId === threadId) {
        const next = queueLiveInstruction(current, text);
        liveRef.current = next;
        setLive(next);
      }
      try {
        await invoke("llm_steer", { threadId, content: text });
      } catch (e) {
        setError(formatInvokeError(e));
        setDraft(text);
        const latest = liveRef.current;
        if (latest && latest.threadId === threadId) {
          const next = dropLastLiveInstruction(latest, text);
          if (next !== latest) {
            liveRef.current = next;
            setLive(next);
          }
        }
      }
      return;
    }
    if (blocked) return;
    const reuse = shouldReusePrompt(source, text, messages);
    searchSeenRef.current.clear();
    busyRef.current = true;
    setBusy(true);
    lastProgressAtRef.current = Date.now();
    setStalled(false);
    setError("");
    setChatNotice("");
    setRetryPrompt("");
    if (source === "draft") setDraft("");
    pinFollow();
    let thread: LlmThreadRow;
    try {
      thread =
        active ?? (await invoke<LlmThreadRow>("llm_create_thread", { title: "" }));
      if (!active) {
        outputWatchRef.current = primeOutputWatch(thread.id, []);
        setActive(thread);
        activeIdRef.current = thread.id;
        const created = thread;
        setThreads((prev) => [created, ...prev.filter((x) => x.id !== created.id)]);
      }
    } catch (e) {
      busyRef.current = false;
      setBusy(false);
      setStalled(false);
      if (source === "draft") setDraft(text);
      setError(formatInvokeError(e));
      return;
    }
    const originId = thread.id;
    generationPromptRef.current = text;
    generationMessageIds.current = new Set(messages.map((row) => row.id));
    const optimisticId = `tmp-${Date.now()}`;
    if (!reuse) generationMessageIds.current.add(optimisticId);
    const started: LiveGeneration = {
      threadId: originId,
      stream: "",
      thinking: "",
      toolHint: "",
      status: "",
      steps: [],
      instructions: [],
      answerAfterSteer: "",
      joining: false,
      batch: 0,
    };
    liveBatcherRef.current?.reset();
    liveRef.current = started;
    setLive(started);
    const optimistic: LlmMessageRow = {
      id: optimisticId,
      threadId: originId,
      role: "user",
      content: text,
      createdAt: Math.floor(Date.now() / 1000),
    };
    // The ref is written in an effect, so a click on the first painted frame can
    // still see null while `active` already names this thread.
    const viewingId = activeIdRef.current ?? active?.id ?? null;
    if (viewingId === originId && !reuse) {
      if (activeIdRef.current == null) activeIdRef.current = originId;
      // Drop a thread load that is still in flight so it cannot erase this row.
      contentEpoch.current += 1;
      setMessages((prev) => [...prev, optimistic]);
    } else if (viewingId === originId && activeIdRef.current == null) {
      activeIdRef.current = originId;
    }
    try {
      const result = await invoke<LlmSendResult>("llm_send", {
        threadId: originId,
        content: text,
        webSearch: webSearch && !!searxngUrl,
        reuse,
      });
      const finishedId = result.thread.id;
      refreshActiveModel(finishedId);
      setThreads((prev) => prev.map((x) => (x.id === finishedId ? result.thread : x)));
      if (result.thinkingBudgetState) {
        setThinkingBudget({
          state: result.thinkingBudgetState,
          tokens: result.thinkingBudgetTokens ?? null,
        });
      }
      const [msgs, srcs] = await Promise.all([
        invoke<LlmMessageRow[]>("llm_list_messages", { threadId: finishedId }),
        invoke<LlmSourceRow[]>("llm_list_sources", { threadId: finishedId }),
      ]);
      rememberSearchHits(finishedId, msgs);
      const partialKind = result.cancelled ? "stopped" : result.error ? "interrupted" : null;
      const kept =
        partialKind == null
          ? msgs
          : keepLivePartial(msgs, finishedId, livePartialText(liveRef.current, finishedId), partialKind);
      if (activeIdRef.current === finishedId) {
        contentEpoch.current += 1;
        setActive(result.thread);
        setMessages(kept);
        setSources(srcs);
      }
      publishBanner(finishedId, bannerFromResult(text, source, result));
    } catch (e) {
      const msg = formatInvokeError(e);
      if (msg.includes("行動予定を実行中です")) {
        publishBanner(originId, {
          error: msg,
          notice: "",
          restoreDraft: source === "draft" ? text : null,
          retryPrompt: text,
        });
      } else if (msg.includes("生成中です")) {
        try {
          await invoke("llm_cancel");
        } catch {
          /* ignore */
        }
        publishBanner(originId, {
          error: "前の生成が途中で止まっていました。停止したので、もう一度送信してください。",
          notice: "",
          restoreDraft: source === "draft" ? text : null,
          retryPrompt: text,
        });
      } else {
        publishBanner(originId, {
          error: msg,
          notice: "",
          restoreDraft: null,
          retryPrompt: text,
        });
      }
      if (activeIdRef.current === originId) {
        try {
          const msgs = await invoke<LlmMessageRow[]>("llm_list_messages", {
            threadId: originId,
          });
          rememberSearchHits(originId, msgs);
          if (activeIdRef.current === originId) {
            contentEpoch.current += 1;
            setMessages(
              keepLivePartial(
                msgs,
                originId,
                livePartialText(liveRef.current, originId),
                "interrupted",
              ),
            );
          }
        } catch {
          /* keep optimistic */
        }
      }
    } finally {
      liveBatcherRef.current?.flush();
      if (liveRef.current?.threadId === originId) {
        liveRef.current = null;
        setLive(null);
      }
      liveBatcherRef.current?.reset();
      busyRef.current = false;
      setBusy(false);
      setStalled(false);
    }
  }

  async function stop() {
    try {
      await invoke("llm_cancel");
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  async function confirmSetting(id: string) {
    if (confirmingRef.current) return;
    confirmingRef.current = id;
    setConfirmingId(id);
    try {
      await invoke("confirm_chat_setting", { id });
      const threadId = activeIdRef.current;
      if (threadId) {
        const msgs = await invoke<LlmMessageRow[]>("llm_list_messages", { threadId });
        setMessages(msgs);
      }
    } catch (e) {
      setError(formatInvokeError(e));
    } finally {
      confirmingRef.current = null;
      setConfirmingId(null);
    }
  }

  async function openWindow(cmd: string) {
    try {
      await invoke(cmd);
    } catch (e) {
      setError(formatInvokeError(e));
    }
  }

  useEffect(() => {
    try {
      localStorage.setItem(SIDEBAR_WIDTH_KEY, String(sidebarWidth));
    } catch {
      /* ignore */
    }
  }, [sidebarWidth]);

  useEffect(() => {
    try {
      localStorage.setItem(PREVIEW_PANE_WIDTH_KEY, String(paneWidth));
    } catch {
      /* ignore */
    }
  }, [paneWidth]);

  const onSidebarResizeStart = useCallback((e: ReactMouseEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    setResizingSidebar(true);
    const startX = e.clientX;
    const startW = sidebarWidth;
    const containerW = rootRef.current?.clientWidth ?? 0;

    const onMove = (ev: MouseEvent) => {
      const next = clampSidebarWidth(startW + (ev.clientX - startX), containerW);
      setSidebarWidth(next);
    };
    const onUp = () => {
      setResizingSidebar(false);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      window.removeEventListener("blur", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    window.addEventListener("blur", onUp);
  }, [sidebarWidth]);

  const onPaneResizeStart = useCallback((e: ReactMouseEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    setResizingPane(true);
    const startX = e.clientX;
    const startW = visiblePaneWidth;
    const containerW = rootRef.current?.clientWidth ?? 0;
    const onMove = (ev: MouseEvent) => {
      const next = clampPreviewPaneWidth(startW - (ev.clientX - startX), containerW, {
        sidebarWidth,
        sidebarCollapsed,
      });
      setPaneWidth(next);
    };
    const onUp = () => {
      setResizingPane(false);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      window.removeEventListener("blur", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    window.addEventListener("blur", onUp);
  }, [visiblePaneWidth, sidebarWidth, sidebarCollapsed]);

  const clearThreadDrag = useCallback(() => {
    const drag = threadDragRef.current;
    threadDragRef.current = null;
    drag?.ghost?.remove();
    setThreadDragId(null);
  }, []);

  const commitThreadReorder = useCallback(
    async (sourceId: string, targetId: string) => {
      const next = reorderIds(
        threadsRef.current.map((t) => t.id),
        sourceId,
        targetId,
      );
      if (!next) return;
      setThreads((prev) => {
        const map = new Map(prev.map((t) => [t.id, t]));
        return next
          .map((id, i) => {
            const t = map.get(id);
            return t ? { ...t, sortOrder: i } : null;
          })
          .filter(Boolean) as LlmThreadRow[];
      });
      try {
        await invoke("llm_reorder_threads", { orderedIds: next });
      } catch (err) {
        setError(formatInvokeError(err));
        await loadThreads();
      }
    },
    [loadThreads],
  );

  const onThreadHandlePointerDown = useCallback(
    (e: ReactPointerEvent<HTMLSpanElement>, id: string) => {
      if (e.button !== 0) return;
      e.preventDefault();
      e.stopPropagation();
      const item = e.currentTarget.closest(".chat-thread-item");
      if (!(item instanceof HTMLElement)) return;
      const rect = item.getBoundingClientRect();
      e.currentTarget.setPointerCapture(e.pointerId);
      threadDragRef.current = {
        pointerId: e.pointerId,
        sourceId: id,
        overId: id,
        started: false,
        startX: e.clientX,
        startY: e.clientY,
        offsetX: e.clientX - rect.left,
        offsetY: e.clientY - rect.top,
        ghost: null,
      };
    },
    [],
  );

  const onThreadHandlePointerMove = useCallback(
    (e: ReactPointerEvent<HTMLSpanElement>) => {
      const drag = threadDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (!drag.started) {
        if (
          Math.hypot(e.clientX - drag.startX, e.clientY - drag.startY) <
          THREAD_DRAG_THRESHOLD
        ) {
          return;
        }
        const item = e.currentTarget.closest(".chat-thread-item");
        if (!(item instanceof HTMLElement)) return;
        drag.started = true;
        drag.ghost = makeThreadDragGhost(
          item,
          e.clientX - drag.offsetX,
          e.clientY - drag.offsetY,
        );
        setThreadDragId(drag.sourceId);
      }
      if (drag.ghost) {
        moveThreadDragGhost(
          drag.ghost,
          e.clientX - drag.offsetX,
          e.clientY - drag.offsetY,
        );
      }
      const body = e.currentTarget.closest(".chat-sidebar-body");
      if (body instanceof HTMLElement) {
        const rect = body.getBoundingClientRect();
        const margin = 36;
        if (e.clientY < rect.top + margin) body.scrollBy(0, -14);
        else if (e.clientY > rect.bottom - margin) body.scrollBy(0, 14);
      }
      drag.overId = threadIdFromPoint(e.clientX, e.clientY);
    },
    [],
  );

  const onThreadHandlePointerUp = useCallback(
    (e: ReactPointerEvent<HTMLSpanElement>) => {
      const drag = threadDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const started = drag.started;
      const sourceId = drag.sourceId;
      const targetId = threadIdFromPoint(e.clientX, e.clientY) ?? drag.overId;
      clearThreadDrag();
      if (started && sourceId && targetId) {
        void commitThreadReorder(sourceId, targetId);
      }
    },
    [clearThreadDrag, commitThreadReorder],
  );

  const onThreadHandlePointerCancel = useCallback(
    (e: ReactPointerEvent<HTMLSpanElement>) => {
      const drag = threadDragRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      clearThreadDrag();
    },
    [clearThreadDrag],
  );

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (modalBlocksAppKeys()) return;
      const action = decideAppKey(e);
      if (action === "save") {
        e.preventDefault();
        return;
      }
      if (action === "focus-search") {
        e.preventDefault();
        if (e.repeat) return;
        if (sidebarCollapsed) {
          flushSync(() => setSidebarCollapsed(false));
        }
        listSearchRef.current?.focus();
        listSearchRef.current?.select();
        return;
      }
      if (action === "rename") {
        if (isEditableTarget(e.target)) return;
        if (!active || renamingId) return;
        e.preventDefault();
        if (e.repeat) return;
        if (sidebarCollapsed) {
          flushSync(() => setSidebarCollapsed(false));
        } else {
          setSidebarCollapsed(false);
        }
        setRenamingId(active.id);
        setRenameDraft(active.title);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, renamingId, sidebarCollapsed]);

  useEffect(() => {
    if (!threadDragId) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape") return;
      ev.preventDefault();
      clearThreadDrag();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [threadDragId, clearThreadDrag]);

  useEffect(() => () => threadDragRef.current?.ghost?.remove(), []);

  return (
    <div
      ref={rootRef}
      className={[
        "chat",
        resizingSidebar || resizingPane ? "chat--resizing" : "",
        sidebarCollapsed ? "chat--sidebar-collapsed" : "",
        chatPreview ? "chat--preview-open" : "",
        threadDragId ? "chat--reordering" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      style={{
        fontSize: `${fontSize}px`,
        gridTemplateColumns: chatGridColumns({
          sidebarWidth,
          sidebarCollapsed,
          paneWidth: chatPreview ? visiblePaneWidth : null,
        }),
      }}
    >
      <aside className="chat-sidebar" aria-hidden={sidebarCollapsed || undefined} inert={sidebarCollapsed}>
        <header className="chat-sidebar-head">
          <h1>チャット</h1>
          <button
            type="button"
            className="chat-btn primary btn btn-primary"
            onClick={() => void createThread()}
            disabled={blocked}
          >
            新規
          </button>
        </header>
        <div className="chat-sidebar-search">
          <span className="chat-sidebar-search-icon" aria-hidden="true">
            <IconSearch />
          </span>
          <input
            ref={listSearchRef}
            className="chat-sidebar-search-input"
            type="text"
            role="searchbox"
            value={listQuery}
            placeholder="会話を検索"
            aria-label="会話を検索"
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => {
              setListQuery(e.target.value);
              setContentHitIds(null);
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape" && listQuery) {
                e.preventDefault();
                setListQuery("");
              }
            }}
          />
          {listQuery ? (
            <button
              type="button"
              className="chat-sidebar-search-clear btn btn-text"
              title="検索を消す"
              aria-label="検索を消す"
              onClick={() => setListQuery("")}
            >
              ×
            </button>
          ) : null}
        </div>
        <div className="chat-sidebar-body">
          {threads.length === 0 ? (
            <p className="chat-muted chat-sidebar-empty">会話はまだありません。</p>
          ) : visibleThreads.length === 0 ? (
            <p className="chat-muted chat-sidebar-empty">
              {listSearching ? "検索中…" : "一致する会話がありません。"}
            </p>
          ) : (
            <ul className="chat-thread-list">
              {visibleThreads.map((t) => {
                const title = threadListTitle(t);
                const q = listQuery.trim();
                const titleHit = q ? matchesListQuery(title, q) : true;
                return (
                <li
                  key={t.id}
                  data-thread-id={t.id}
                  className={[
                    t.id === active?.id ? "chat-thread-item active" : "chat-thread-item",
                    threadDragId === t.id ? "chat-thread-item--dragging" : "",
                    generatingThreadId === t.id ? "chat-thread-item--generating" : "",
                  ]
                    .filter(Boolean)
                    .join(" ")}
                >
                  <span
                    className="chat-thread-handle"
                    title="ドラッグで並べ替え"
                    aria-hidden="true"
                    onPointerDown={(e) => onThreadHandlePointerDown(e, t.id)}
                    onPointerMove={onThreadHandlePointerMove}
                    onPointerUp={onThreadHandlePointerUp}
                    onPointerCancel={onThreadHandlePointerCancel}
                  >
                    <IconGrip />
                  </span>
                  {renamingId === t.id ? (
                    <input
                      className="chat-rename"
                      value={renameDraft}
                      autoFocus
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onBlur={() => void commitRename(t.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          if (isImeEnter(e)) return;
                          e.preventDefault();
                          void commitRename(t.id);
                        }
                        if (e.key === "Escape") setRenamingId(null);
                      }}
                    />
                  ) : (
                    <button
                      type="button"
                      className="chat-thread-title btn btn-text"
                      title="ダブルクリックで名前変更"
                      onClick={() => void selectThread(t.id)}
                      onDoubleClick={() => {
                        setRenamingId(t.id);
                        setRenameDraft(t.title);
                      }}
                    >
                      {q && titleHit ? highlightText(title, q) : title}
                    </button>
                  )}
                  {generatingThreadId === t.id ? (
                    <span className="chat-thread-generating">生成中</span>
                  ) : null}
                  {q && !titleHit ? (
                    <span className="chat-thread-hit">内容</span>
                  ) : null}
                  {unreadThreadSet.has(t.id) ? (
                    <span className="chat-thread-unread" aria-hidden="true" />
                  ) : null}
                  <button
                    type="button"
                    className="chat-icon-btn danger btn btn-danger"
                    title="削除"
                    aria-label="会話を削除"
                    disabled={blocked}
                    onClick={() => void deleteThread(t)}
                  >
                    <IconTrash />
                  </button>
                </li>
                );
              })}
            </ul>
          )}
        </div>
        <OcrProgressHint />
        <footer className="chat-sidebar-foot">
          <button
            type="button"
            className="chat-nav-link btn btn-text"
            title="検索"
            aria-label="検索"
            onClick={() => void openWindow("show_popup_window")}
          >
            <IconSearch />
          </button>
          <button
            type="button"
            className="chat-nav-link btn btn-text"
            title="ノート"
            aria-label="ノート"
            onClick={() => void openWindow("show_notes_window")}
          >
            <IconNotes />
          </button>
          <button
            type="button"
            className="chat-nav-link btn btn-text"
            title="行動予定"
            aria-label={pendingAriaLabel(pendingCount)}
            onClick={() => void openWindow("show_routines_window")}
          >
            <IconRoutines />
            {pendingBadge ? <span className="nav-pending-badge">{pendingBadge}</span> : null}
          </button>
          <button
            type="button"
            className="chat-nav-link btn btn-text"
            title="設定"
            aria-label="設定"
            onClick={() => void openWindow("show_settings_window")}
          >
            <IconSettings />
          </button>
        </footer>
      </aside>

      <div
        className="chat-splitter chat-splitter-side"
        role="separator"
        aria-orientation="vertical"
        aria-label="会話リストの幅を変更"
        aria-valuemin={SIDEBAR_MIN}
        aria-valuemax={SIDEBAR_MAX}
        aria-valuenow={sidebarWidth}
        aria-hidden={sidebarCollapsed || undefined}
        inert={sidebarCollapsed}
        onMouseDown={onSidebarResizeStart}
      />

      <main className="chat-main">
        <div className="chat-main-bar">
          <button
            type="button"
            className="chat-btn chat-sidebar-toggle btn btn-secondary"
            aria-expanded={!sidebarCollapsed}
            aria-label={sidebarCollapsed ? "会話一覧を表示" : "会話一覧を隠す"}
            title={sidebarCollapsed ? "会話一覧を表示" : "会話一覧を隠す"}
            onClick={() => setSidebarCollapsed((value) => !value)}
          >
            <IconSidebar />
          </button>
          <div className="chat-main-title" title={active ? threadListTitle(active) : "新しい会話"}>
            {active ? threadListTitle(active) : "新しい会話"}
          </div>
          <div
            className={
              indexSearch ? "chat-main-scope" : "chat-main-scope is-inactive"
            }
          >
            <ChatScopePicker
              disabled={blocked || !active}
              threadId={active?.id ?? null}
              pathPrefix={active?.pathPrefix ?? ""}
              onApplied={applyThreadScope}
              onError={setError}
            />
          </div>
          <ChatNotePicker
            disabled={blocked || !active}
            threadId={active?.id ?? null}
            noteId={active?.noteId ?? ""}
            onApplied={applyThreadNote}
            onError={setError}
          />
          <div className="chat-main-bar-end">
            <button
              type="button"
              className="chat-btn btn btn-secondary"
              aria-expanded={chatPreview?.kind === "timeline"}
              title="この会話の質問をタイムラインで見る"
              disabled={!active}
              onClick={toggleTimeline}
            >
              {TIMELINE_PANE_TITLE}
            </button>
            <button
              type="button"
              className="chat-btn btn btn-secondary"
              title="Argos の出力フォルダを開く"
              onClick={() => void openOutputFolder()}
            >
              出力フォルダ
            </button>
          </div>
        </div>
        <div className="chat-log-wrap">
        <div
          className={detailsHold && showLive ? "chat-log chat-log-no-anchor" : "chat-log"}
          ref={listRef}
          onScroll={onLogScroll}
          onWheel={noteUserScroll}
          onPointerDown={noteUserScroll}
          onPointerMove={noteUserScroll}
          onPointerUp={noteUserScroll}
          onPointerCancel={noteUserScroll}
          onTouchMove={noteUserScroll}
          onKeyDown={noteUserScroll}
        >
          <div className="chat-log-content" ref={logContentRef}>
          {messages.length === 0 && !showLive ? (
            indexedFolderCount === 0 ? (
              <div className="chat-empty-setup">
                <p className="chat-muted chat-empty">
                  まずは話しかけてみてください。初期設定や使い方も、このままチャットで一緒に進められます。
                </p>
                <div className="chat-starters">
                  <button
                    type="button"
                    className="chat-starter btn btn-secondary"
                    disabled={blocked}
                    onClick={() => void send("初期設定を一緒に進める", "resend")}
                  >
                    初期設定を一緒に進める
                  </button>
                  <button
                    type="button"
                    className="chat-starter btn btn-secondary"
                    disabled={blocked}
                    onClick={() => void send("できることを聞く", "resend")}
                  >
                    できることを聞く
                  </button>
                </div>
              </div>
            ) : indexedFolderCount == null ? (
              <p className="chat-muted chat-empty chat-empty-quiet"> </p>
            ) : (
              <ChatEmptyContinue
                notes={continueNotes}
                runs={continueRuns}
                modelReady={!!activeModel}
                onPickNote={(note) => void continueWithNote(note)}
                onOpenRun={(run) => void openContinueRun(run)}
                onOpenSettings={() => void openWindow("show_settings_window")}
              />
            )
          ) : (
            transcript.map((item, itemIndex) => {
              if (item.kind === "process") {
                const leftovers: string[] = [];
                const files: OfficeCardFile[] = [];
                const seenFiles = new Set<string>();
                const notes: { id: string; title: string }[] = [];
                const seenNotes = new Set<string>();
                for (const id of item.artifactMessageIds) {
                  const message = messages.find((row) => row.id === id);
                  if (message?.role === "tool") {
                    const office = editOfficeFileLink(message.toolName, message.content);
                    if (office) leftovers.push(...office.leftovers);
                  }
                  for (const file of officeCards.get(id) ?? []) {
                    if (seenFiles.has(file.name)) continue;
                    seenFiles.add(file.name);
                    files.push(file);
                  }
                  for (const note of noteLinks.get(id) ?? []) {
                    if (seenNotes.has(note.id)) continue;
                    seenNotes.add(note.id);
                    notes.push(note);
                  }
                }
                const summaryIds: string[] = [];
                const seenSummary = new Set<string>();
                for (const entry of item.entries) {
                  if (renderedMessageIds.has(entry.messageId) || seenSummary.has(entry.messageId)) {
                    continue;
                  }
                  seenSummary.add(entry.messageId);
                  summaryIds.push(entry.messageId);
                }
                for (const id of item.artifactMessageIds) {
                  if (renderedMessageIds.has(id) || seenSummary.has(id)) continue;
                  seenSummary.add(id);
                  summaryIds.push(id);
                }
                const turnHeld = searchMemory[item.userId] ?? [];
                const showTurnSearch = !item.hasAnswer && turnHeld.length > 0;
                const turnPlan = showTurnSearch
                  ? planSearchBadges(turnHeld, { streaming: false, answerText: "" })
                  : null;
                const turnCollapsed = turnPlan ? groupSources(turnPlan.collapsed) : [];
                return (
                  <Fragment key={`process:${item.userId}:${itemIndex}`}>
                    <article className="chat-msg process">
                      <ProcessDisclosure
                        thinkingCount={item.thinkingCount}
                        toolCount={item.toolCount}
                        entries={item.entries}
                      />
                      {leftovers.length > 0 ? (
                        <div className="chat-office-out">
                          <div className="chat-office-left">
                            {leftovers.map((line, index) => (
                              <div key={`${index}:${line}`}>{line}</div>
                            ))}
                          </div>
                        </div>
                      ) : null}
                      {files.length > 0 ? (
                        <OfficeFileCards
                          files={files}
                          onOpen={openSavedFile}
                          onPreview={(file) => openChatPreview({ kind: "output", file }, true)}
                        />
                      ) : null}
                      {notes.length > 0 ? (
                        <NoteOpenCards notes={notes} onOpen={(id) => void openNote(id)} />
                      ) : null}
                      {turnCollapsed.length > 0 ? (
                        <SearchResultDisclosure count={turnCollapsed.length}>
                          {turnCollapsed.map((g) => (
                            <CiteChip
                              key={g.key}
                              source={g.representative}
                              citeNo={g.citeNo}
                              label={chipLabel(g.representative)}
                              onOpen={(s) => void openSource(s)}
                            />
                          ))}
                        </SearchResultDisclosure>
                      ) : null}
                    </article>
                    {summaryIds.map((id) => (
                      <SummaryAfterMessage
                        key={id}
                        messageId={id}
                        throughId={active?.summaryThroughId ?? ""}
                        summary={active?.summary ?? ""}
                        onOpenNote={(noteId) => void openNote(noteId)}
                      />
                    ))}
                  </Fragment>
                );
              }
              const m = item.message;
              if (m.kind === "quick") {
                const throughId = active?.summaryThroughId ?? "";
                const summaryText = (active?.summary ?? "").trim();
                if (summaryText && throughId === m.id) {
                  return (
                    <SummaryAfterMessage
                      key={`summary:${m.id}`}
                      messageId={m.id}
                      throughId={throughId}
                      summary={active?.summary ?? ""}
                      onOpenNote={(noteId) => void openNote(noteId)}
                    />
                  );
                }
                return null;
              }
              const index = messages.findIndex((row) => row.id === m.id);
              const isNotice = m.kind === "notice";
              const isRoutine = m.kind === "routine";
              const skipAnswerSources = isNotice || isRoutine;
              const cited =
                m.role === "assistant" && !skipAnswerSources
                  ? citedForMessage(sources, m.id)
                  : [];
              const pool =
                m.role === "assistant" && !skipAnswerSources
                  ? sourcesForFinishedAnswer({
                      cited,
                      held: item.isAnswer ? (searchMemory[item.userId] ?? []) : [],
                      uncitedInThread: danglingSearchSources(sources),
                      rememberedIds: rememberedSearchIds,
                      includeDangling: item.isAnswer && !showLive && m.id === lastAnswerId,
                    })
                  : [];
              const searchPlan =
                m.role === "assistant" && !skipAnswerSources
                  ? planSearchBadges(pool, { streaming: false, answerText: m.content })
                  : { visible: [] as LlmSourceRow[], collapsed: [] as LlmSourceRow[] };
              const visibleGroups = groupSources(searchPlan.visible);
              const collapsedGroups = groupSources(searchPlan.collapsed);
              const citeInfo = openableCitesFromGroups(
                groupSources([...searchPlan.visible, ...searchPlan.collapsed]),
              );
              const calls = toolCallNames(m.toolCalls);
              const completeness =
                m.role === "assistant" && !isNotice ? answerCompletenessLabel(m.kind) : "";
              const officeFile = isNotice ? parseOfficeFileNotice(m.content) : null;
              const settingConfirm = isNotice ? parseSettingConfirm(m.content) : null;
              const cards = officeCards.get(m.id) ?? [];
              const notes = noteLinks.get(m.id) ?? [];
              const showArticle =
                m.role === "user" ||
                isNotice ||
                m.content.trim().length > 0 ||
                cards.length > 0 ||
                notes.length > 0 ||
                visibleGroups.length > 0 ||
                collapsedGroups.length > 0 ||
                (!item.suppressProcess && (m.reasoning ?? "").trim().length > 0) ||
                (!item.suppressProcess && calls.length > 0);
              const roleClass =
                m.role === "user"
                  ? timelineHitId === m.id
                    ? `chat-msg user ${TIMELINE_HIGHLIGHT_CLASS}`
                    : "chat-msg user"
                  : isNotice
                    ? "chat-msg assistant notice"
                    : "chat-msg assistant";
              return (
                <Fragment key={m.id}>
                {showArticle ? (
                <article
                  className={roleClass}
                  data-message-id={m.role === "user" ? m.id : undefined}
                >
                  {m.role === "assistant" && !item.suppressProcess && (m.reasoning ?? "").trim() ? (
                    <details className="chat-thinking">
                      <summary>思考</summary>
                      <div className="chat-thinking-body">{m.reasoning}</div>
                    </details>
                  ) : null}
                  {m.role === "assistant" ? (
                    <>
                      {completeness ? (
                        <p className="chat-answer-flag">{completeness}</p>
                      ) : null}
                      {!item.suppressProcess && calls.length > 0 ? (
                        <p className="chat-tool-hint">{calls.join("、")}</p>
                      ) : null}
                      {settingConfirm ? (
                        <div className="chat-office-file">
                          <span>{settingConfirm.line}</span>
                          <button
                            type="button"
                            className="chat-office-open btn btn-primary"
                            disabled={confirmingId !== null}
                            onClick={() => void confirmSetting(settingConfirm.id)}
                          >
                            変更する
                          </button>
                        </div>
                      ) : officeFile ? (
                        <div className="chat-office-file">
                          <span>{officeFile.label}</span>
                        </div>
                      ) : m.content.trim() ? (
                        <AssistantBody
                          text={m.content}
                          hanFixes={parseScriptFix(m.scriptFix)?.fixes}
                          citeNos={citeInfo.nos}
                          onCite={(n) => {
                            const s = citeInfo.byNo.get(n);
                            if (s) void openSource(s);
                          }}
                          onOpenNote={(id) => void openNote(id)}
                          onChoice={applyTemplate}
                          choicesDisabled={blocked}
                          onLayout={scrollAfterLayout}
                          onCopy={(text) => void copyMessage(text)}
                          onOpenInPane={openSnippetInPane}
                        />
                      ) : null}
                      {isNotice ? null : (
                        <ForeignReplyFoot
                          content={m.content}
                          toolCalls={m.toolCalls}
                          originalContent={m.originalContent}
                          scriptFix={m.scriptFix}
                          userText={recentUserText(messages.slice(0, index))}
                        />
                      )}
                      {cards.length > 0 ? (
                        <OfficeFileCards
                          files={cards}
                          onOpen={openSavedFile}
                          onPreview={(file) => openChatPreview({ kind: "output", file }, true)}
                        />
                      ) : null}
                      {notes.length > 0 ? (
                        <NoteOpenCards notes={notes} onOpen={(id) => void openNote(id)} />
                      ) : null}
                    </>
                  ) : (
                    <UserPromptBody text={m.content} />
                  )}
                  {m.role === "user" && m.kind === UNAPPLIED_INSTRUCTION_KIND ? (
                    <p className="chat-unapplied">{UNAPPLIED_INSTRUCTION_LABEL}</p>
                  ) : null}
                  {m.role === "user" ? (
                    <div className="chat-msg-actions">
                      <UserPromptSentAt createdAt={m.createdAt} />
                      <button
                        type="button"
                        className="chat-tpl btn btn-text"
                        disabled={blocked}
                        onClick={() => void send(m.content, "resend")}
                      >
                        再送
                      </button>
                      <button
                        type="button"
                        className="chat-tpl btn btn-text"
                        onClick={() => void copyMessage(m.content)}
                      >
                        コピー
                      </button>
                    </div>
                  ) : null}
                  {showsUncitedNotice(m.content, cited) ? (
                    <p className="chat-answer-flag">{UNCITED_ANSWER_NOTICE}</p>
                  ) : null}
                  {visibleGroups.length > 0 ? (
                    <div className="chat-msg-cites" aria-label="出典">
                      {visibleGroups.map((g) => (
                        <CiteChip
                          key={g.key}
                          source={g.representative}
                          citeNo={g.citeNo}
                          label={chipLabel(g.representative)}
                          onOpen={(s) => void openSource(s)}
                        />
                      ))}
                    </div>
                  ) : null}
                  {collapsedGroups.length > 0 ? (
                    <SearchResultDisclosure count={collapsedGroups.length}>
                      {collapsedGroups.map((g) => (
                        <CiteChip
                          key={g.key}
                          source={g.representative}
                          citeNo={g.citeNo}
                          label={chipLabel(g.representative)}
                          onOpen={(s) => void openSource(s)}
                        />
                      ))}
                    </SearchResultDisclosure>
                  ) : null}
                  {m.role === "assistant" && !isNotice && m.content.trim() ? (
                    <div className="chat-msg-actions">
                      <button
                        type="button"
                        className="chat-tpl btn btn-text"
                        aria-label="回答をコピー"
                        onClick={() => void copyMessage(m.content)}
                      >
                        コピー
                      </button>
                      <NoteDestPicker
                        buttonClassName="chat-tpl"
                        triggerKind="text"
                        title="ここまでの会話を要約してノートへ"
                        disabled={blocked || summarizing}
                        onPick={(id) => void summarizeToNote(m.id, id)}
                      >
                        ノートへ
                      </NoteDestPicker>
                    </div>
                  ) : null}
                  {(() => {
                    const metrics = answerMetricsLabel(m);
                    return metrics ? <p className="chat-answer-metrics">{metrics}</p> : null;
                  })()}
                </article>
                ) : null}
                <SummaryAfterMessage
                  messageId={m.id}
                  throughId={active?.summaryThroughId ?? ""}
                  summary={active?.summary ?? ""}
                  onOpenNote={(noteId) => void openNote(noteId)}
                />
                </Fragment>
              );
            })
          )}
          {showLive
            ? liveTail.map((piece, index) => {
                if (piece.kind === "process") {
                  const counts = countLiveSteps(piece.steps);
                  return (
                    <article key={`process-${index}`} className="chat-msg process">
                      <ProcessDisclosure
                        thinkingCount={counts.thinking}
                        toolCount={counts.tools}
                        entries={liveProcessEntries(piece.steps)}
                      />
                    </article>
                  );
                }
                if (piece.kind === "answer") {
                  return (
                    <article key={`above-${index}`} className="chat-msg assistant">
                      <AssistantBody
                        text={piece.text}
                        citeNos={liveCiteInfo.nos}
                        onCite={(n) => {
                          const s = liveCiteInfo.byNo.get(n);
                          if (s) void openSource(s);
                        }}
                        onOpenNote={(id) => void openNote(id)}
                        onChoice={applyTemplate}
                        choicesDisabled
                        onLayout={scrollAfterLayout}
                        onCopy={(text) => void copyMessage(text)}
                        onOpenInPane={openSnippetInPane}
                      />
                    </article>
                  );
                }
                if (piece.kind === "instruction") {
                  return (
                    <article
                      key={`steer-${index}:${piece.text}`}
                      className={
                        piece.applied ? "chat-msg user" : "chat-msg user is-pending"
                      }
                    >
                      <UserPromptBody text={piece.text} />
                      <div className="chat-msg-actions">
                        <UserPromptSentAt createdAt={piece.createdAt} />
                        <button
                          type="button"
                          className="chat-tpl btn btn-text"
                          disabled={blocked}
                          onClick={() => void send(piece.text, "resend")}
                        >
                          再送
                        </button>
                        <button
                          type="button"
                          className="chat-tpl btn btn-text"
                          onClick={() => void copyMessage(piece.text)}
                        >
                          コピー
                        </button>
                      </div>
                    </article>
                  );
                }
                return (
                  <article
                    key="stream"
                    className="chat-msg assistant streaming"
                    ref={setLiveMessageEl}
                  >
                    {liveSteps.length > 0 ? (
                      <ProcessDisclosure
                        thinkingCount={liveStepCounts.thinking}
                        toolCount={liveStepCounts.tools}
                        entries={liveProcessEntries(liveSteps)}
                      />
                    ) : null}
                    {status ? <p className="chat-tool-hint">{status}</p> : null}
                    {thinking.trim() ? (
                      <details className="chat-thinking">
                        <summary>
                          {activityLabel || (busy ? "思考中（表示する）" : "思考")}
                        </summary>
                        <div className="chat-thinking-body">{thinking}</div>
                      </details>
                    ) : activityLabel && !status ? (
                      <p className="chat-tool-hint">{activityLabel}</p>
                    ) : null}
                    <AssistantBody
                      text={
                        stream ||
                        (!thinking && !toolHint && !status ? "生成中…" : "")
                      }
                      citeNos={liveCiteInfo.nos}
                      onCite={(n) => {
                        const s = liveCiteInfo.byNo.get(n);
                        if (s) void openSource(s);
                      }}
                      onOpenNote={(id) => void openNote(id)}
                      onChoice={applyTemplate}
                      choicesDisabled
                      streaming={!!stream}
                      onLayout={scrollAfterLayout}
                      onCopy={(text) => void copyMessage(text)}
                      onOpenInPane={openSnippetInPane}
                    />
                    {stream.trim() ? (
                      <div className="chat-msg-actions">
                        <button
                          type="button"
                          className="chat-tpl btn btn-text"
                          aria-label="回答をコピー"
                          onClick={() => void copyMessage(stream)}
                        >
                          コピー
                        </button>
                      </div>
                    ) : null}
                    {streamNotice ? (
                      <p className="chat-foreign-notice">{streamNotice}</p>
                    ) : null}
                    {liveVisibleGroups.length > 0 ? (
                      <div className="chat-msg-cites" aria-label="今回の出典">
                        {liveVisibleGroups.map((g) => (
                          <CiteChip
                            key={g.key}
                            source={g.representative}
                            citeNo={g.citeNo}
                            label={chipLabel(g.representative)}
                            onOpen={(s) => void openSource(s)}
                          />
                        ))}
                      </div>
                    ) : null}
                    {liveCollapsedGroups.length > 0 ? (
                      <SearchResultDisclosure count={liveCollapsedGroups.length}>
                        {liveCollapsedGroups.map((g) => (
                          <CiteChip
                            key={g.key}
                            source={g.representative}
                            citeNo={g.citeNo}
                            label={chipLabel(g.representative)}
                            onOpen={(s) => void openSource(s)}
                          />
                        ))}
                      </SearchResultDisclosure>
                    ) : null}
                  </article>
                );
              })
            : null}
          {ocrBusy && !busy ? (
            <p className="chat-tool-hint">画像を読み取っています…</p>
          ) : null}
          </div>
        </div>
        {!followBottom ? (
          <button type="button" className="chat-jump-latest btn btn-secondary" onClick={jumpToLatest}>
            ↓最新へ
          </button>
        ) : null}
        </div>
        {error ? (
          <p className="chat-error">
            <span>{error}</span>
            {retryPrompt ? (
              <button
                type="button"
                className="chat-error-retry btn btn-secondary"
                disabled={blocked}
                onClick={() => {
                  if (draft.trim() === retryPrompt.trim()) setDraft("");
                  void send(retryPrompt, "resend");
                }}
              >
                再送
              </button>
            ) : null}
          </p>
        ) : null}
        {notice ? (
          <p className="chat-notice">
            {notice}
            {summaryNoteId ? (
              <>
                {" "}
                <button
                  type="button"
                  className="chat-notice-undo btn btn-secondary"
                  onClick={() => void openNote(summaryNoteId)}
                >
                  ノートを開く
                </button>
              </>
            ) : null}
          </p>
        ) : null}
        <form
          className={dropActive ? "chat-composer drop-active" : "chat-composer"}
          onSubmit={(e) => {
            e.preventDefault();
            void send();
          }}
        >
          {pendingGroups.length > 0 ? (
            <div className="chat-sources" aria-label="これから読む出典">
              {pendingGroups.map((g) => {
                const s = g.representative;
                const expandable = sourceCanExpand(s);
                const fileGrain = isFileGrain(s);
                const image = isImageSource(s);
                const ocr = groupOcrState(g, ocrBusy);
                const n = g.citeNo;
                const web = isWebSource(s);
                const remote = isRemoteSource(s);
                const chipClass = [
                  "chat-source-chip",
                  fileGrain || image ? "file" : "",
                  ocr.interrupted ? "ocr-error" : "",
                ]
                  .filter(Boolean)
                  .join(" ");
                const badge = ocr.badge
                  ? ocr.badge
                  : remote
                    ? "リモート"
                    : web
                      ? "ウェブ"
                      : fileGrain && !image
                        ? "全文"
                        : null;
                const label = chipLabel(s);
                return (
                  <span key={g.key} className={chipClass}>
                    {expandable ? (
                      <button
                        type="button"
                        className="chat-source-grain btn btn-text"
                        disabled={blocked}
                        title={
                          fileGrain
                            ? "クリックで段落に戻す"
                            : "クリックでファイル全体を読ませる"
                        }
                        onClick={() => void toggleSourceGrain(s)}
                      >
                        {citePrefix(n)}{label}
                        {badge ? (
                          <span className="chat-source-badge">{badge}</span>
                        ) : null}
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="chat-source-grain btn btn-text"
                        title={sourceOpenTitle(s)}
                        onClick={() => void openSource(s)}
                      >
                        {citePrefix(n)}{label}
                        {badge ? (
                          <span className="chat-source-badge">{badge}</span>
                        ) : null}
                      </button>
                    )}
                    {ocr.interrupted ? (
                      <button
                        type="button"
                        className="chat-source-retry btn btn-text"
                        title="再読み取り"
                        aria-label="再読み取り"
                        disabled={blocked}
                        onClick={() => void retryOcr(s.id)}
                      >
                        再試行
                      </button>
                    ) : null}
                    {s.path.trim() ? (
                      <button
                        type="button"
                        className="chat-source-openfile btn btn-text"
                        title={sourceOpenTitle(s)}
                        aria-label={sourceOpenTitle(s)}
                        onClick={() => void openSource(s)}
                      >
                        <IconOpenFile />
                      </button>
                    ) : null}
                    <button
                      type="button"
                      className="chat-source-remove btn btn-text"
                      title="出典を外す"
                      aria-label={`${label}を外す`}
                      disabled={blocked}
                      onClick={() => void removeSource(s.id)}
                    >
                      ×
                    </button>
                  </span>
                );
              })}
            </div>
          ) : null}
          <div className="chat-composer-tools">
            <button
              type="button"
              className="chat-tpl btn btn-text"
              title="ファイルを会話に添付"
              disabled={blocked}
              onClick={() => void pickFiles()}
            >
              ファイル添付
            </button>
            {searxngUrl ? (
              <button
                type="button"
                className={`chat-tpl chat-web-toggle${webSearch ? " is-active" : ""} btn btn-text`}
                disabled={busy}
                title={
                  webSearch
                    ? indexSearch
                      ? "インデックス検索時に公開ウェブも使う。ウェブ検索オン時は検索語のみ外部に送信されます"
                      : "公開ウェブだけを検索する。ウェブ検索オン時は検索語のみ外部に送信されます"
                    : "オフ。クリックでウェブ検索を足す。ウェブ検索オン時は検索語のみ外部に送信されます"
                }
                aria-pressed={webSearch}
                aria-label={
                  webSearch
                    ? "ウェブ検索オン。ウェブ検索オン時は検索語のみ外部に送信されます"
                    : "ウェブ検索オフ。ウェブ検索オン時は検索語のみ外部に送信されます"
                }
                onClick={() => setWebSearch((v) => !v)}
              >
                {webSearch ? "ウェブ検索オン" : "ウェブ検索オフ"}
              </button>
            ) : null}
            <button
              type="button"
              className={`chat-tpl chat-web-toggle${indexSearch ? " is-active" : ""} btn btn-text`}
              disabled={busy || !active}
              title={
                indexSearch
                  ? "この会話のインデックスを検索する"
                  : "オフ。クリックでインデックス検索を足す"
              }
              aria-pressed={indexSearch}
              onClick={() => void toggleIndexSearch()}
            >
              {indexSearch ? "インデックス検索オン" : "インデックス検索オフ"}
            </button>
            <div className="chat-prompt-model">
              <PromptLibrary text={draft} disabled={busy} onRecall={applyTemplate} />
              <ModelSwitcher
                model={activeModel}
                threadId={active?.id ?? null}
                disabled={busy}
                onSelected={() => refreshActiveModel()}
                onError={setError}
              />
            </div>
            <ChatContextQuiet
              used={meter.used}
              limit={meter.limit}
              nearBudget={nearBudget}
              thinkingBudget={thinkingBudget}
            />
          </div>
          {subagentWorking ? (
            <p className="chat-quiet-status" role="status">
              {SUBAGENT_WORKING_LABEL}
            </p>
          ) : null}
          {stalled && onGeneratingThread && !subagentWorking && !status.trim() ? (
            <p className="chat-quiet-status" role="status">
              {CHAT_STALL_LABEL}
            </p>
          ) : null}
          <div className="chat-composer-row">
            <textarea
              ref={textareaRef}
              rows={3}
              value={draft}
              placeholder={
                onGeneratingThread
                  ? "追加の指示（次の区切りで反映。Enter で送る）"
                  : "メッセージを入力（Enter で送信、Shift+Enter で改行）"
              }
              onChange={(e) => setDraft(e.target.value)}
              onPaste={(e) => {
                void pasteClipboardImage(e);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  if (isImeEnter(e)) return;
                  e.preventDefault();
                  void send();
                }
              }}
            />
            <div className="chat-composer-actions">
              {onGeneratingThread ? (
                <>
                  <button
                    type="submit"
                    className="chat-btn primary btn btn-primary"
                    disabled={!draft.trim() || attaching}
                  >
                    送信
                  </button>
                  <button type="button" className="chat-btn btn btn-secondary" onClick={() => void stop()}>
                    停止
                  </button>
                </>
              ) : ocrBusy || summarizing ? (
                <button type="button" className="chat-btn btn btn-secondary" onClick={() => void stop()}>
                  停止
                </button>
              ) : (
                <button
                  type="submit"
                  className="chat-btn primary btn btn-primary"
                  disabled={busy || !draft.trim() || attaching}
                >
                  送信
                </button>
              )}
            </div>
          </div>
        </form>
      </main>
      {chatPreview ? (
        <>
          <div
            className="chat-splitter chat-splitter-pane"
            role="separator"
            aria-orientation="vertical"
            aria-label={
              chatPreview.kind === "timeline" ? "タイムラインの幅を変更" : "プレビューの幅を変更"
            }
            aria-valuemin={PREVIEW_PANE_MIN}
            aria-valuemax={
              previewPaneMaxWidth(rootRef.current?.clientWidth, {
                sidebarWidth,
                sidebarCollapsed,
              }) ?? paneWidth
            }
            aria-valuenow={visiblePaneWidth}
            onMouseDown={onPaneResizeStart}
          />
          <aside
            className="chat-preview-pane"
            data-chat-preview-pane
            aria-label={chatPreview.kind === "timeline" ? TIMELINE_PANE_TITLE : "プレビュー"}
            tabIndex={-1}
            onMouseDown={(event) => {
              const target = event.target;
              if (!(target instanceof HTMLElement)) return;
              if (target.closest("button, a, input, textarea, select, label")) return;
              event.currentTarget.focus();
            }}
            onKeyDown={(event) => {
              if (event.key !== "Escape" || chatPreview.kind !== "output") return;
              event.preventDefault();
              closeChatPreview();
            }}
          >
            <div className="chat-preview-head">
              <div className="chat-preview-title">{previewItemTitle(chatPreview)}</div>
              {chatPreview.kind === "output" ? (
                <button
                  type="button"
                  className="chat-preview-open btn btn-secondary"
                  onClick={() => void openPreviewItem(chatPreview)}
                >
                  開く
                </button>
              ) : null}
              <button
                type="button"
                className="chat-preview-close btn btn-secondary"
                onClick={() => closeChatPreview()}
              >
                閉じる
              </button>
            </div>
            <div className="chat-preview-body">
              {chatPreview.kind === "output" ? (
                <OutputPaneBody file={chatPreview.file} />
              ) : chatPreview.kind === "timeline" ? (
                <ChatTimelinePane entries={timelineItems} onJump={onTimelineJump} />
              ) : chatPreview.kind === "snippet" ? (
                <ChatSnippetPane snippet={chatPreview.snippet} />
              ) : (
                <PreviewView
                  embedded
                  target={chatPreview.target}
                  onClose={closeChatPreview}
                />
              )}
            </div>
          </aside>
        </>
      ) : null}
      {confirmDialog}
    </div>
  );
}
