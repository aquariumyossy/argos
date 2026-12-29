import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";
import { TIMELINE_HIGHLIGHT_CLASS, TIMELINE_HIGHLIGHT_MS } from "./chatTimeline";

const thread = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

const docxNotice = [
  "Wordファイルを保存しました（Argos の出力フォルダ）",
  "[[argos-office]]\tdocx\t契約メモ.docx",
].join("\n");

const xlsxNotice = [
  "Excelファイルを保存しました（Argos の出力フォルダ）",
  "[[argos-office]]\txlsx\t売上集計.xlsx",
].join("\n");

type Row = {
  id: string;
  threadId: string;
  role: string;
  content: string;
  createdAt: number;
  kind?: string;
};

let rows: Row[] = [];
let threads = [thread];

const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;

const { mockInvoke, focusHandlers } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  focusHandlers: [] as Array<(event: { payload: boolean }) => void>,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async () => () => {},
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onFocusChanged: async (cb: (event: { payload: boolean }) => void) => {
      focusHandlers.push(cb);
      return () => {
        const index = focusHandlers.indexOf(cb);
        if (index >= 0) focusHandlers.splice(index, 1);
      };
    },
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

function row(id: string, role: string, content: string, extra: Partial<Row> = {}): Row {
  return {
    id,
    threadId: thread.id,
    role,
    content,
    createdAt: rows.length + 1,
    ...extra,
  };
}

function pane(): HTMLElement | null {
  const node = document.querySelector("[data-chat-preview-pane]");
  return node instanceof HTMLElement ? node : null;
}

function timelineButton(): HTMLElement {
  return screen.getByRole("button", { name: "タイムライン" });
}

async function renderChat() {
  const view = render(<Chat />);
  const ready = rows.find((item) => item.threadId === thread.id && item.content.trim());
  if (ready) {
    await screen.findByText(ready.content);
  } else {
    await screen.findByRole("button", { name: "タイムライン" });
  }
  return view;
}

function userArticle(id: string): HTMLElement {
  const node = [...document.querySelectorAll("article.chat-msg.user")].find(
    (item) => item.getAttribute("data-message-id") === id,
  );
  if (!(node instanceof HTMLElement)) throw new Error(`missing article ${id}`);
  return node;
}

function timelineNode(id: string): HTMLElement {
  const node = [...(pane()?.querySelectorAll("[data-timeline-message]") ?? [])].find(
    (item) => item.getAttribute("data-timeline-message") === id,
  );
  if (!(node instanceof HTMLElement)) throw new Error(`missing timeline node ${id}`);
  return node;
}

beforeEach(() => {
  rows = [];
  threads = [thread];
  localStorage.clear();
  focusHandlers.length = 0;
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1400 });
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; threadId?: string }) => {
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
        return threads;
      case "llm_get_active_thread":
        return threads[0] ?? null;
      case "llm_set_active_thread": {
        const found = threads.find((item) => item.id === args?.id) ?? threads[0];
        if (!found) return null;
        threads = [found, ...threads.filter((item) => item.id !== found.id)];
        return found;
      }
      case "llm_create_thread": {
        const created = {
          ...thread,
          id: "thread-new",
          title: "",
          createdAt: 3,
          updatedAt: 4,
        };
        threads = [created, ...threads.filter((item) => item.id !== created.id)];
        return created;
      }
      case "llm_list_messages":
        return rows.filter((item) => !args?.threadId || item.threadId === args.threadId);
      case "llm_list_sources":
        return [];
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "list_notes":
        return [];
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
    configurable: true,
    writable: true,
    value: originalScrollIntoView,
  });
  vi.restoreAllMocks();
});

describe("chat timeline pane", () => {
  it("opens and closes from the toolbar and keeps the stored pane width", async () => {
    localStorage.setItem("argos.chat.previewPaneWidth", "360");
    rows = [row("u1", "user", "最初の質問", { createdAt: 1 })];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 900 });
    await renderChat();

    const bar = document.querySelector(".chat-main-bar");
    expect(
      [...(bar?.querySelectorAll("button") ?? [])].map(
        (button) => button.getAttribute("aria-label") || button.textContent,
      ),
    ).toEqual(["会話一覧を隠す", "検索範囲", "対象ノート", "タイムライン", "出力フォルダ"]);
    expect(timelineButton().getAttribute("aria-expanded")).toBe("false");
    expect(pane()).toBeNull();

    fireEvent.click(timelineButton());
    const openPane = pane();
    expect(openPane).toBeTruthy();
    expect(openPane?.getAttribute("aria-label")).toBe("タイムライン");
    expect(openPane?.querySelector(".chat-preview-title")?.textContent).toBe("タイムライン");
    expect(openPane?.querySelector(".chat-preview-open")).toBeNull();
    expect(openPane?.querySelector(".chat-preview-close")?.textContent).toBe("閉じる");
    expect(timelineButton().getAttribute("aria-expanded")).toBe("true");
    expect(document.querySelector(".chat")?.classList.contains("chat--sidebar-collapsed")).toBe(
      true,
    );
    expect(document.querySelector(".chat")?.getAttribute("style")).toContain("360px");
    expect(
      document.querySelector(".chat-splitter-pane")?.getAttribute("aria-label"),
    ).toBe("タイムラインの幅を変更");

    fireEvent.click(timelineButton());
    expect(pane()).toBeNull();
    expect(timelineButton().getAttribute("aria-expanded")).toBe("false");
    expect(document.querySelector(".chat")?.classList.contains("chat--sidebar-collapsed")).toBe(
      false,
    );

    fireEvent.click(timelineButton());
    fireEvent.click(pane()!.querySelector(".chat-preview-close")!);
    expect(pane()).toBeNull();
  });

  it("shows prompts oldest first, clamps extra lines, and badges unapplied ones", async () => {
    rows = [
      row("u-new", "user", "新しい質問", { createdAt: 5 }),
      row("a1", "assistant", "途中の回答", { createdAt: 4 }),
      row("u-old", "user", "  古い   質問  ", { createdAt: 1 }),
      row("u-long", "user", "一行目\n二行目\n三行目は畳む", { createdAt: 6 }),
      row("u-held", "user", "反映前の指示", { createdAt: 7, kind: "unapplied" }),
    ];
    await renderChat();
    fireEvent.click(timelineButton());
    const openPane = pane();
    expect(openPane).toBeTruthy();
    const nodes = [...(openPane?.querySelectorAll(".chat-timeline-node") ?? [])];
    expect(nodes.map((node) => node.querySelector(".chat-timeline-text")?.textContent)).toEqual([
      "古い 質問",
      "新しい質問",
      "一行目\n二行目",
      "反映前の指示",
    ]);
    const clamped = nodes[2]?.querySelector(".chat-timeline-text");
    expect(clamped).toBeInstanceOf(HTMLElement);
    expect((clamped as HTMLElement).style.webkitLineClamp).toBe("2");
    expect(nodes[2]?.getAttribute("title")).toBe("一行目\n二行目\n三行目は畳む");
    expect(openPane?.querySelectorAll(".chat-timeline-mark")).toHaveLength(4);
    expect(nodes[0]?.querySelector(".chat-timeline-badge")).toBeNull();
    expect(nodes[3]?.querySelector(".chat-timeline-badge")?.textContent).toBe("未反映");
    expect(within(openPane as HTMLElement).getByText("未反映")).toBeTruthy();
    expect(
      [...document.querySelectorAll("article.chat-msg.user")].map((node) =>
        node.getAttribute("data-message-id"),
      ),
    ).toEqual(["u-new", "u-old", "u-long", "u-held"]);
    expect(
      document.querySelector("article.chat-msg.assistant")?.hasAttribute("data-message-id"),
    ).toBe(false);
  });

  it("says there are no questions yet", async () => {
    rows = [row("a1", "assistant", "返答だけです")];
    await renderChat();
    fireEvent.click(timelineButton());
    expect(pane()?.querySelector(".chat-timeline-empty")?.textContent).toBe(
      "質問はまだありません",
    );
    expect(pane()?.querySelector(".chat-timeline-node")).toBeNull();
  });

  it("jumps to the user message, pauses follow, and highlights it", async () => {
    rows = [
      row('quote"]', "user", "引用符を含む質問", { createdAt: 1 }),
      row("u2", "user", "次の質問", { createdAt: 2 }),
    ];
    const view = await renderChat();
    fireEvent.click(timelineButton());
    expect(screen.queryByRole("button", { name: "↓最新へ" })).toBeNull();

    const timeouts: number[] = [];
    const realSet = window.setTimeout.bind(window);
    const realClear = window.clearTimeout.bind(window);
    const setSpy = vi.spyOn(window, "setTimeout").mockImplementation(((
      fn: TimerHandler,
      ms?: number,
      ...args: unknown[]
    ) => {
      const id = realSet(fn, ms, ...(args as []));
      if (ms === TIMELINE_HIGHLIGHT_MS) timeouts.push(Number(id));
      return id;
    }) as typeof window.setTimeout);
    const cleared: number[] = [];
    const clearSpy = vi.spyOn(window, "clearTimeout").mockImplementation(((id: number) => {
      cleared.push(Number(id));
      return realClear(id);
    }) as typeof window.clearTimeout);
    const quoteId = 'quote"]';
    let scrolled: HTMLElement | null = null;
    let scrollArgs: unknown = null;
    Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
      configurable: true,
      writable: true,
      value(this: HTMLElement, arg: unknown) {
        scrolled = this;
        scrollArgs = arg;
      },
    });

    const quote = userArticle(quoteId);
    fireEvent.click(timelineNode(quoteId));
    expect(screen.getByRole("button", { name: "↓最新へ" })).toBeTruthy();
    expect(quote.classList.contains(TIMELINE_HIGHLIGHT_CLASS)).toBe(true);
    expect(scrolled).toBe(quote);
    expect(scrollArgs).toEqual({ block: "center" });
    expect(timeouts).toHaveLength(1);

    Object.defineProperty(HTMLElement.prototype, "scrollIntoView", {
      configurable: true,
      writable: true,
      value: undefined,
    });
    expect(() => {
      fireEvent.click(timelineNode("u2"));
    }).not.toThrow();
    const second = userArticle("u2");
    expect(second.classList.contains(TIMELINE_HIGHLIGHT_CLASS)).toBe(true);
    expect(quote.classList.contains(TIMELINE_HIGHLIGHT_CLASS)).toBe(false);
    expect(timeouts).toHaveLength(2);
    expect(cleared).toContain(timeouts[0]);

    view.unmount();
    expect(cleared).toContain(timeouts[1]);
    setSpy.mockRestore();
    clearSpy.mockRestore();
  });

  it("replaces an open timeline with a new output file, then returns when asked", async () => {
    rows = [
      row("u", "user", "作って", { createdAt: 1 }),
      row("n1", "assistant", docxNotice, { kind: "notice", createdAt: 2 }),
      row("reply", "assistant", "できました。", { createdAt: 3 }),
    ];
    await renderChat();
    await screen.findByRole("button", { name: "契約メモ.docx をプレビュー" });
    expect(pane()).toBeNull();
    fireEvent.click(timelineButton());
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("タイムライン");

    rows = [...rows, row("n2", "assistant", xlsxNotice, { kind: "notice", createdAt: 4 })];
    expect(focusHandlers.length).toBeGreaterThan(0);
    await act(async () => {
      focusHandlers[0]!({ payload: true });
    });
    await waitFor(() => {
      expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("売上集計.xlsx");
    });
    expect(pane()?.querySelector(".chat-preview-open")).toBeTruthy();
    expect(pane()?.getAttribute("aria-label")).toBe("プレビュー");
    expect(timelineButton().getAttribute("aria-expanded")).toBe("false");

    fireEvent.click(timelineButton());
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("タイムライン");
    expect(pane()?.querySelector(".chat-preview-open")).toBeNull();
    expect(timelineButton().getAttribute("aria-expanded")).toBe("true");
  });

  it("replaces an open timeline on a narrow window, and still does not open a closed pane", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 900 });
    rows = [
      row("u", "user", "作って", { createdAt: 1 }),
      row("n1", "assistant", docxNotice, { kind: "notice", createdAt: 2 }),
      row("reply", "assistant", "できました。", { createdAt: 3 }),
    ];
    await renderChat();
    await screen.findByRole("button", { name: "契約メモ.docx をプレビュー" });
    expect(pane()).toBeNull();

    rows = [...rows, row("n2", "assistant", xlsxNotice, { kind: "notice", createdAt: 4 })];
    expect(focusHandlers.length).toBeGreaterThan(0);
    await act(async () => {
      focusHandlers[0]!({ payload: true });
    });
    await screen.findByRole("button", { name: "売上集計.xlsx をプレビュー" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(pane()).toBeNull();

    cleanup();
    rows = [
      row("u", "user", "作って", { createdAt: 1 }),
      row("n1", "assistant", docxNotice, { kind: "notice", createdAt: 2 }),
      row("reply", "assistant", "できました。", { createdAt: 3 }),
    ];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 900 });
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "タイムライン" }));
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("タイムライン");

    rows = [...rows, row("n2", "assistant", xlsxNotice, { kind: "notice", createdAt: 4 })];
    await act(async () => {
      focusHandlers[0]!({ payload: true });
    });
    await waitFor(() => {
      expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("売上集計.xlsx");
    });
  });

  it("closes the timeline when the conversation changes or a new one is created", async () => {
    const other = { ...thread, id: "thread-b", title: "別の会話" };
    threads = [thread, other];
    rows = [row("u1", "user", "最初の質問")];
    await renderChat();
    fireEvent.click(timelineButton());
    expect(pane()).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    await waitFor(() => expect(pane()).toBeNull());

    fireEvent.click(timelineButton());
    expect(pane()).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    await waitFor(() => expect(pane()).toBeNull());
  });
});
