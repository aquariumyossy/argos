import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";

type Handler = (event: { payload: unknown }) => void;

const { mockInvoke, listeners } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, Handler>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: Handler) => {
    listeners.set(name, cb);
    return () => {
      if (listeners.get(name) === cb) listeners.delete(name);
    };
  },
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onFocusChanged: async () => () => {},
    onCloseRequested: async () => () => {},
  }),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: async () => () => {},
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: vi.fn(),
}));

vi.mock("mermaid", () => ({
  default: {
    initialize: () => {},
    render: async () => ({ svg: "<svg></svg>" }),
  },
}));

const thread = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

type Row = {
  id: string;
  threadId: string;
  role: string;
  content: string;
  createdAt: number;
  reasoning?: string;
  toolCalls?: string;
  toolName?: string;
  kind?: string;
};

type Source = {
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
  kind?: string;
  citeNo?: number;
  citedAssistantMessageId?: string;
  injectedUserMessageId?: string;
  grain?: string;
};

let messages: Row[] = [];
let sources: Source[] = [];
let releaseSend: () => void = () => {};

function calls(names: string[]): string {
  return JSON.stringify(
    names.map((name, index) => ({
      id: `c${index}`,
      type: "function",
      function: { name, arguments: "{}" },
    })),
  );
}

function row(partial: Partial<Row> & Pick<Row, "id" | "role" | "content">): Row {
  return {
    threadId: thread.id,
    createdAt: messages.length + 1,
    ...partial,
  };
}

function src(partial: Partial<Source> & Pick<Source, "id" | "title">): Source {
  return {
    threadId: thread.id,
    sortOrder: sources.length,
    origin: "tool",
    path: partial.id,
    paragraphId: "",
    body: "本文",
    query: "解除",
    createdAt: 1,
    kind: "text",
    citeNo: 0,
    ...partial,
  };
}

const editName = "契約書_編集済み（2026-11-12 09-30-00）.docx";
const editReport = [
  `出力ファイル: ${editName}`,
  `[[argos-office]]\tdocx\t${editName}`,
  "元ファイル: 契約書.docx",
  "残存: あり",
  "「残件」が残っています。",
].join("\n");
const docxNotice = [
  "Wordファイルを保存しました（Argos の出力フォルダ）",
  "[[argos-office]]\tdocx\t契約メモ.docx",
].join("\n");

beforeEach(() => {
  messages = [];
  sources = [];
  releaseSend = () => {};
  listeners.clear();
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "is_app_ready":
        return true;
      case "get_settings":
        return {
          fontSize: 14,
          llmMaxContextTokens: 131_072,
          searxngUrl: "",
          searchMode: "local",
        };
      case "llm_thinking_budget":
        return { state: "unset" };
      case "llm_list_threads":
        return [thread];
      case "llm_get_active_thread":
        return thread;
      case "llm_list_messages":
        return messages.map((row) => ({ ...row }));
      case "llm_list_sources":
        return sources.map((row) => ({ ...row }));
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "list_notes":
        return [];
      case "get_active_note":
        return null;
      case "get_note_review":
        return null;
      case "llm_send":
        return new Promise((resolve) => {
          releaseSend = () => {
            resolve({
              thread,
              userMessage: messages.find((row) => row.role === "user") ?? null,
              assistantMessage: [...messages].reverse().find((row) => row.role === "assistant") ?? null,
              cancelled: false,
              error: null,
            });
          };
        });
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

async function renderChat() {
  render(<Chat />);
  await screen.findByRole("button", { name: "再送" });
}

describe("search result badges", () => {
  it("collapses discovered hits while streaming and keeps manual and note sources", async () => {
    messages = [row({ id: "u", role: "user", content: "調べて" })];
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");

    sources = [
      src({
        id: "manual",
        origin: "attach",
        title: "契約書.txt",
        path: "C:/docs/契約書.txt",
        citeNo: 4,
        grain: "unit",
        sortOrder: 1,
      }),
      src({
        id: "note",
        origin: "tool",
        kind: "note",
        title: "事件メモ",
        path: "note:abc",
        citeNo: 5,
        sortOrder: 2,
      }),
      src({ id: "s1", title: "官報", path: "C:/docs/官報.pdf", citeNo: 1, sortOrder: 3 }),
      src({ id: "s2", title: "債権届出書", path: "C:/docs/届出.docx", citeNo: 2, sortOrder: 4 }),
      src({
        id: "s3",
        title: "解説ページ",
        path: "https://example.com/law",
        kind: "web",
        citeNo: 23,
        sortOrder: 5,
      }),
    ];
    const onSources = listeners.get("llm-sources-updated");
    if (!onSources) throw new Error("llm-sources-updated is not listening");
    await act(async () => {
      onSources({ payload: { threadId: thread.id } });
    });

    const disclosure = await screen.findByText("検索結果（3件）");
    const details = disclosure.closest("details");
    if (!(details instanceof HTMLDetailsElement)) throw new Error("search disclosure missing");
    expect(details.classList.contains("chat-search-results")).toBe(true);
    expect(details.open).toBe(false);
    expect(details.textContent).toContain("官報");
    expect(details.textContent).toContain("債権届出書");
    expect(details.textContent).toContain("解説ページ");

    const composer = screen.getByLabelText("これから読む出典");
    expect(within(composer).getByRole("button", { name: "[4] 契約書.txt" })).toBeTruthy();
    const note = screen.getByRole("button", { name: "[5] 事件メモ" });
    expect(details.contains(note)).toBe(false);
    expect(details.contains(composer)).toBe(false);

    fireEvent.click(disclosure);
    expect(details.open).toBe(true);
    expect(within(details).getByRole("button", { name: "[1] 官報" })).toBeTruthy();
    expect(within(details).getByRole("button", { name: "[23] 解説ページ" })).toBeTruthy();
  });

  it("shows cited search badges after the answer and keeps the rest collapsed", async () => {
    messages = [row({ id: "u", role: "user", content: "調べて" })];
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    sources = [
      src({ id: "s1", title: "官報", path: "C:/docs/官報.pdf", citeNo: 1, sortOrder: 1 }),
      src({ id: "s2", title: "債権届出書", path: "C:/docs/届出.docx", citeNo: 2, sortOrder: 2 }),
      src({
        id: "s3",
        title: "解説ページ",
        path: "https://example.com/law",
        kind: "web",
        citeNo: 23,
        sortOrder: 3,
      }),
      src({
        id: "manual",
        origin: "attach",
        title: "契約書.txt",
        path: "C:/docs/契約書.txt",
        citeNo: 4,
        sortOrder: 4,
      }),
      src({
        id: "note",
        origin: "tool",
        kind: "note",
        title: "事件メモ",
        path: "note:abc",
        citeNo: 5,
        sortOrder: 5,
      }),
    ];
    const onSources = listeners.get("llm-sources-updated");
    if (!onSources) throw new Error("llm-sources-updated is not listening");
    await act(async () => {
      onSources({ payload: { threadId: thread.id } });
    });
    await screen.findByText("検索結果（3件）");

    messages = [
      row({ id: "u2", role: "user", content: "調べて", createdAt: 2 }),
      row({
        id: "a",
        role: "assistant",
        content: "索引は [1]、ウェブは [23] です。",
        createdAt: 3,
      }),
    ];
    sources = [
      src({
        id: "s1",
        title: "官報",
        path: "C:/docs/官報.pdf",
        citeNo: 1,
        sortOrder: 1,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u2",
      }),
      src({
        id: "s3",
        title: "解説ページ",
        path: "https://example.com/law",
        kind: "web",
        citeNo: 23,
        sortOrder: 3,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u2",
      }),
      src({
        id: "manual",
        origin: "attach",
        title: "契約書.txt",
        path: "C:/docs/契約書.txt",
        citeNo: 4,
        sortOrder: 4,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u2",
      }),
      src({
        id: "note",
        origin: "tool",
        kind: "note",
        title: "事件メモ",
        path: "note:abc",
        citeNo: 5,
        sortOrder: 5,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u2",
      }),
    ];
    await act(async () => {
      releaseSend();
    });

    await screen.findByText(/索引は/);
    const cited = screen.getByRole("button", { name: "[1] 官報" });
    const web = screen.getByRole("button", { name: "[23] 解説ページ" });
    const manual = screen.getByRole("button", { name: "[4] 契約書.txt" });
    const note = screen.getByRole("button", { name: "[5] 事件メモ" });
    const rest = screen.getByText("検索結果（1件）");
    const details = rest.closest("details");
    if (!(details instanceof HTMLDetailsElement)) throw new Error("remaining disclosure missing");
    expect(details.open).toBe(false);
    expect(details.contains(cited)).toBe(false);
    expect(details.contains(web)).toBe(false);
    expect(details.contains(manual)).toBe(false);
    expect(details.contains(note)).toBe(false);
    expect(details.textContent).toContain("債権届出書");
    fireEvent.click(rest);
    expect(within(details).getByRole("button", { name: "[2] 債権届出書" })).toBeTruthy();
  });

  it("does not hide every hit when the answer has no citation", async () => {
    messages = [
      row({ id: "u", role: "user", content: "調べて" }),
      row({ id: "a", role: "assistant", content: "該当する記述はありません。" }),
    ];
    sources = [
      src({ id: "s1", title: "官報", path: "C:/docs/官報.pdf", citeNo: 1, sortOrder: 1 }),
      src({ id: "s2", title: "債権届出書", path: "C:/docs/届出.docx", citeNo: 2, sortOrder: 2 }),
      src({
        id: "s3",
        title: "解説ページ",
        path: "https://example.com/law",
        kind: "web",
        citeNo: 3,
        sortOrder: 3,
      }),
      src({
        id: "manual",
        origin: "attach",
        title: "契約書.txt",
        path: "C:/docs/契約書.txt",
        citeNo: 4,
        sortOrder: 4,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u",
      }),
      src({
        id: "note",
        origin: "tool",
        kind: "note",
        title: "事件メモ",
        path: "note:note-1",
        citeNo: 5,
        sortOrder: 5,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u",
      }),
    ];
    await renderChat();
    const summary = await screen.findByText("検索結果（3件）");
    const details = summary.closest("details");
    if (!(details instanceof HTMLDetailsElement)) throw new Error("search disclosure missing");
    expect(details.open).toBe(false);
    const manual = screen.getByRole("button", { name: "[4] 契約書.txt" });
    const note = screen.getByRole("button", { name: "[5] 事件メモ" });
    expect(details.contains(manual)).toBe(false);
    expect(details.contains(note)).toBe(false);
    const loose = [...document.querySelectorAll(".chat-cite-badge")].filter(
      (el) => !details.contains(el),
    );
    expect(loose.map((el) => el.textContent)).toEqual(
      expect.arrayContaining(["[4] 契約書.txt", "[5] 事件メモ"]),
    );
    expect(loose.some((el) => (el.textContent ?? "").includes("官報"))).toBe(false);
    fireEvent.click(summary);
    expect(within(details).getByRole("button", { name: "[1] 官報" })).toBeTruthy();
    expect(within(details).getByRole("button", { name: "[2] 債権届出書" })).toBeTruthy();
    expect(within(details).getByRole("button", { name: "[3] 解説ページ" })).toBeTruthy();
  });

  it("keeps search results on the previous answer when a routine post arrives", async () => {
    messages = [
      row({ id: "u", role: "user", content: "調べて" }),
      row({ id: "a", role: "assistant", content: "契約は成立しています [1]" }),
      row({
        id: "r",
        role: "assistant",
        kind: "routine",
        content: "【行動予定: 毎朝の確認】（2026-12-22 16:38）\n根拠は [1] です。",
      }),
    ];
    sources = [
      src({
        id: "s1",
        title: "官報",
        path: "C:/docs/官報.pdf",
        citeNo: 1,
        sortOrder: 1,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u",
      }),
    ];
    await renderChat();
    expect(await screen.findByText("契約は成立しています")).toBeTruthy();
    expect(screen.getByText(/根拠は \[1\] です。/)).toBeTruthy();
    const answer = screen.getByText("契約は成立しています").closest("article");
    const routine = screen.getByText(/根拠は \[1\] です。/).closest("article");
    if (!(answer instanceof HTMLElement) || !(routine instanceof HTMLElement)) {
      throw new Error("answer articles missing");
    }
    expect(within(answer).getByRole("button", { name: "[1] 官報" })).toBeTruthy();
    expect(within(routine).queryByRole("button", { name: "[1] 官報" })).toBeNull();
    const routineCite = [...routine.querySelectorAll("a, button")].filter((el) =>
      (el.textContent ?? "").includes("[1]"),
    );
    expect(routineCite).toHaveLength(0);
  });
});

describe("uncited answer notice", () => {
  const notice = "引用なし（以下の出典候補を参照してください）";
  const candidate = () =>
    src({
      id: "s1",
      title: "官報",
      path: "C:/docs/官報.pdf",
      citeNo: 1,
      sortOrder: 1,
      citedAssistantMessageId: "a",
      injectedUserMessageId: "",
    });

  it("lists the stored candidates under an answer that cites nothing", async () => {
    messages = [
      row({ id: "u", role: "user", content: "調べて" }),
      row({ id: "a", role: "assistant", content: "該当する記述はあります。" }),
    ];
    sources = [candidate()];
    await renderChat();
    const shown = await screen.findByText(notice);
    expect(shown.classList.contains("chat-answer-flag")).toBe(true);
    const summary = screen.getByText("検索結果（1件）");
    expect(shown.compareDocumentPosition(summary) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.click(summary);
    expect(screen.getByRole("button", { name: "[1] 官報" })).toBeTruthy();
  });

  it("stays quiet when the answer cites a source", async () => {
    messages = [
      row({ id: "u", role: "user", content: "調べて" }),
      row({ id: "a", role: "assistant", content: "官報にあります [1]" }),
    ];
    sources = [{ ...candidate(), injectedUserMessageId: "u" }];
    await renderChat();
    expect(await screen.findByRole("button", { name: "[1] 官報" })).toBeTruthy();
    expect(screen.queryByText(notice)).toBeNull();
  });

  it("stays quiet when an uncited answer has no candidates", async () => {
    messages = [
      row({ id: "u", role: "user", content: "要約して" }),
      row({ id: "a", role: "assistant", content: "要約です。" }),
    ];
    sources = [
      src({
        id: "manual",
        origin: "attach",
        title: "契約書.txt",
        citeNo: 1,
        citedAssistantMessageId: "a",
        injectedUserMessageId: "u",
      }),
    ];
    await renderChat();
    expect(await screen.findByRole("button", { name: "[1] 契約書.txt" })).toBeTruthy();
    expect(screen.queryByText(notice)).toBeNull();
  });

  it("does not list an earlier candidate as a source of the running turn", async () => {
    messages = [
      row({ id: "u", role: "user", content: "調べて" }),
      row({ id: "a", role: "assistant", content: "該当する記述はあります。" }),
    ];
    sources = [candidate()];
    await renderChat();
    await screen.findByText(notice);
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const streaming = document.querySelector(".chat-msg.streaming");
    if (!(streaming instanceof HTMLElement)) throw new Error("streaming message missing");
    expect(within(streaming).queryByText(/検索結果/)).toBeNull();
    expect(streaming.textContent).not.toContain("官報");
  });
});

describe("thinking and tool history", () => {
  it("collapses a finished multi-step turn and keeps the file notice visible", async () => {
    messages = [
      row({ id: "u", role: "user", content: "直して" }),
      row({
        id: "a1",
        role: "assistant",
        content: "",
        reasoning: "考え1",
        toolCalls: calls(["search_index", "read_unit"]),
      }),
      row({ id: "t1", role: "tool", content: "ヒット", toolName: "search_index" }),
      row({ id: "t2", role: "tool", content: "本文", toolName: "read_unit" }),
      row({
        id: "a2",
        role: "assistant",
        content: "",
        reasoning: "考え2",
        toolCalls: calls(["edit_office"]),
      }),
      row({ id: "t3", role: "tool", content: editReport, toolName: "edit_office" }),
      row({ id: "n", role: "assistant", content: docxNotice, kind: "notice" }),
      row({ id: "a3", role: "assistant", content: "できました。" }),
    ];
    await renderChat();
    const summary = await screen.findByText("処理の過程（思考 2回・ツール 3回）");
    const process = summary.closest("details");
    if (!(process instanceof HTMLDetailsElement)) throw new Error("process disclosure missing");
    expect(document.querySelectorAll("details.chat-process")).toHaveLength(1);
    expect(process.open).toBe(false);
    expect(screen.getByText("できました。")).toBeTruthy();
    const saved = screen.getByText("Wordファイルを保存しました（Argos の出力フォルダ）");
    const open = screen.getByRole("button", { name: `${editName} を開く` });
    const leftover = screen.getByText("「残件」が残っています。");
    expect(process.contains(saved)).toBe(false);
    expect(process.contains(open)).toBe(false);
    expect(process.contains(leftover)).toBe(false);
    expect(screen.getByText("できました。").compareDocumentPosition(open) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    fireEvent.click(summary);
    expect(process.open).toBe(true);
    expect(process.textContent).toContain("考え1");
    expect(process.textContent).toContain("考え2");
    expect(process.textContent).toContain("search_index、read_unit");
    expect(process.textContent).toContain("edit_office");
    expect(within(process).getByText("search_index の結果")).toBeTruthy();
    expect(within(process).getByText("read_unit の結果")).toBeTruthy();
  });

  it("shows only the active step while tools are still running", async () => {
    messages = [row({ id: "u", role: "user", content: "直して" })];
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const onDelta = listeners.get("llm-chat-delta");
    if (!onDelta) throw new Error("llm-chat-delta is not listening");
    const emit = async (text: string, kind: string) => {
      await act(async () => {
        onDelta({
          payload: { requestId: "req-1", threadId: thread.id, text, kind },
        });
      });
    };
    await emit("考え1", "reasoning");
    await emit("search_index…", "tool");
    await emit("考え2", "reasoning");
    await emit("read_unit…", "tool");
    await emit("考え3", "reasoning");
    await emit("edit_office…", "tool");

    expect(screen.getByText("処理中: edit_office（全6ステップ）")).toBeTruthy();
    const streaming = document.querySelector(".chat-msg.streaming");
    if (!(streaming instanceof HTMLElement)) throw new Error("streaming message missing");
    const process = streaming.querySelector("details.chat-process");
    if (!(process instanceof HTMLDetailsElement)) throw new Error("live process missing");
    expect(streaming.querySelectorAll("details.chat-process")).toHaveLength(1);
    expect(process.querySelector("summary")?.textContent).toBe("処理の過程（思考 3回・ツール 2回）");
    const looseThinking = [...streaming.querySelectorAll("details.chat-thinking")].filter(
      (node) => !process.contains(node),
    );
    expect(looseThinking).toHaveLength(0);
    expect(process.open).toBe(false);
    fireEvent.click(process.querySelector("summary")!);
    expect(process.textContent).toContain("考え1");
    expect(process.textContent).toContain("search_index");
    expect(process.textContent).toContain("read_unit");
    expect(screen.queryByText("処理中: edit_office（全6ステップ）")).toBeTruthy();
  });
});
