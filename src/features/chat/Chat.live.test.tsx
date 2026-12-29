import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";
import { PASTE_WHILE_GENERATING, PASTE_WHILE_READING } from "./pasteImage";
import { contextMeterLabel, contextMeterLimit } from "./contextEstimate";
import { SUMMARY_TITLE } from "./conversationSummary";

type Handler = (event: { payload: unknown }) => void;

const { mockInvoke, mockWriteText, listeners, focusHandlers } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  mockWriteText: vi.fn(async (_text: string) => {}),
  listeners: new Map<string, Handler>(),
  focusHandlers: [] as Array<(event: { payload: boolean }) => void>,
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

vi.mock("mermaid", () => ({
  default: {
    initialize: () => {},
    render: async () => ({ svg: "<svg></svg>" }),
  },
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
  writeText: (text: string) => mockWriteText(text),
}));

const threadA = {
  id: "thread-a",
  title: "契約の相談",
  pathPrefix: "",
  noteId: "",
  sortOrder: 0,
  createdAt: 1,
  updatedAt: 2,
};

const threadB = {
  id: "thread-b",
  title: "別の会話",
  pathPrefix: "",
  noteId: "",
  sortOrder: 1,
  createdAt: 1,
  updatedAt: 1,
};

const originalUser = {
  id: "m1",
  threadId: "thread-a",
  role: "user",
  content: "最初の質問",
  createdAt: 1,
};

const messagesB = [
  {
    id: "mb",
    threadId: "thread-b",
    role: "user",
    content: "別スレッドの発言",
    createdAt: 1,
  },
];

let messagesA: Array<
  typeof originalUser & {
    reasoning?: string;
    originalContent?: string;
    scriptFix?: string;
    kind?: string;
    toolCalls?: string;
    toolName?: string;
  }
> = [originalUser];
let finishMessages: typeof messagesA | null = null;
let sourcesA: Array<Record<string, unknown>> = [];
let pastedAttachResult: Record<string, unknown> | null = null;
let releaseSend: () => void = () => {};

const meterLimit = contextMeterLimit(131_072);
const meterA = contextMeterLabel(2222, meterLimit);
const meterB = contextMeterLabel(1111, meterLimit);

function sendCalls() {
  return mockInvoke.mock.calls.filter((call) => call[0] === "llm_send");
}

async function emitDelta(threadId: string, text: string, kind = "content") {
  const handler = listeners.get("llm-chat-delta");
  if (!handler) throw new Error("llm-chat-delta is not listening");
  await act(async () => {
    handler({
      payload: { requestId: "req-1", threadId, text, kind },
    });
  });
  if (kind === "content" || kind === "reasoning") {
    await act(async () => {
      if (vi.isFakeTimers()) vi.advanceTimersByTime(90);
      else await new Promise((resolve) => setTimeout(resolve, 90));
    });
  }
}

type ObservedResize = {
  callback: ResizeObserverCallback;
  target: Element;
};

const observedResizes: ObservedResize[] = [];

class ContentResizeObserver {
  constructor(private readonly callback: ResizeObserverCallback) {}
  observe(target: Element) {
    observedResizes.push({ callback: this.callback, target });
  }
  unobserve(target: Element) {
    const index = observedResizes.findIndex(
      (entry) => entry.callback === this.callback && entry.target === target,
    );
    if (index >= 0) observedResizes.splice(index, 1);
  }
  disconnect() {
    for (let index = observedResizes.length - 1; index >= 0; index -= 1) {
      if (observedResizes[index].callback === this.callback) observedResizes.splice(index, 1);
    }
  }
}

function notifyResizeObservers(target?: Element) {
  const callbacks: ResizeObserverCallback[] = [];
  for (const entry of observedResizes) {
    if (target && entry.target !== target) continue;
    if (!callbacks.includes(entry.callback)) callbacks.push(entry.callback);
  }
  if (callbacks.length === 0) {
    throw new Error(
      target
        ? "ResizeObserver is not observing this element"
        : "content ResizeObserver is not attached",
    );
  }
  for (const callback of callbacks) callback([], {} as ResizeObserver);
}

function notifyLogResize() {
  notifyResizeObservers();
}

function notifyElementResize(target: Element) {
  notifyResizeObservers(target);
}

function notifyContentResize(content: HTMLElement, height: number) {
  Object.defineProperty(content, "offsetHeight", {
    configurable: true,
    get: () => height,
  });
  notifyLogResize();
}

/** jsdom does not clamp scrollTop. A real log cannot scroll past scrollHeight - clientHeight. */
function installLogGeometry(
  log: HTMLElement,
  initial: { scrollHeight: number; clientHeight: number; clientWidth?: number },
) {
  let scrollHeight = initial.scrollHeight;
  let clientHeight = initial.clientHeight;
  let clientWidth = initial.clientWidth ?? 0;
  let scrollTop = 0;
  const maxTop = () => Math.max(0, scrollHeight - clientHeight);
  Object.defineProperty(log, "scrollHeight", {
    configurable: true,
    get: () => scrollHeight,
  });
  Object.defineProperty(log, "clientHeight", {
    configurable: true,
    get: () => clientHeight,
  });
  Object.defineProperty(log, "clientWidth", {
    configurable: true,
    get: () => clientWidth,
  });
  Object.defineProperty(log, "scrollTop", {
    configurable: true,
    get: () => scrollTop,
    set(value: number) {
      scrollTop = Math.min(Math.max(0, value), maxTop());
    },
  });
  return {
    maxTop,
    scrollHeight: () => scrollHeight,
    setScrollHeight(next: number) {
      scrollHeight = next;
    },
    setClientWidth(next: number) {
      clientWidth = next;
    },
    resize(next: { scrollHeight?: number; clientHeight?: number }) {
      if (next.scrollHeight != null) scrollHeight = next.scrollHeight;
      if (next.clientHeight != null) clientHeight = next.clientHeight;
      const max = maxTop();
      if (scrollTop > max) {
        scrollTop = max;
        fireEvent.scroll(log);
      }
    },
  };
}

async function renderChat() {
  render(<Chat />);
  await screen.findByRole("button", { name: "コピー" });
}

beforeEach(() => {
  observedResizes.length = 0;
  focusHandlers.length = 0;
  vi.stubGlobal("ResizeObserver", ContentResizeObserver);
  messagesA = [originalUser];
  finishMessages = null;
  sourcesA = [];
  pastedAttachResult = null;
  releaseSend = () => {};
  listeners.clear();
  mockWriteText.mockReset();
  mockWriteText.mockResolvedValue(undefined);
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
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
        return [threadA, threadB];
      case "llm_get_active_thread":
        return threadA;
      case "llm_set_active_thread":
        return args?.id === threadB.id ? threadB : threadA;
      case "llm_list_messages":
        return (args?.threadId === threadB.id ? messagesB : messagesA).map((row) => ({
          ...row,
        }));
      case "llm_list_sources":
        return args?.threadId === threadB.id ? [] : sourcesA;
      case "llm_preview_source_file":
        return { chars: 20, units: 1, hardCap: 100 };
      case "llm_file_grain_meter":
        return { tokens: 40, bodyTrimmed: false };
      case "llm_set_source_grain": {
        const onSources = listeners.get("llm-sources-updated");
        queueMicrotask(() => {
          onSources?.({ payload: { threadId: threadA.id } });
        });
        return {
          source: sourcesA[0] ?? null,
          sources: sourcesA,
          removed: 0,
        };
      }
      case "llm_context_meter":
        return args?.threadId === threadB.id ? 1111 : 2222;
      case "llm_set_thread_search": {
        const enabled = Boolean(args?.searchEnabled);
        const base = args?.id === threadB.id ? threadB : threadA;
        return { ...base, searchEnabled: enabled };
      }
      case "llm_attach_pasted_image":
        return pastedAttachResult;
      case "llm_send": {
        const content = String(args?.content ?? "");
        const reuse = Boolean(args?.reuse);
        return new Promise((resolve) => {
          releaseSend = () => {
            const sent = {
              id: "m-user-2",
              threadId: threadA.id,
              role: "user",
              content,
              createdAt: 2,
            };
            messagesA = finishMessages ?? [
              originalUser,
              ...(reuse ? [] : [sent]),
              {
                id: "m-asst",
                threadId: threadA.id,
                role: "assistant",
                content: "完成した回答",
                createdAt: 3,
              },
            ];
            resolve({
              thread: threadA,
              userMessage: messagesA[1],
              assistantMessage: messagesA[2],
              cancelled: false,
              error: null,
            });
          };
        });
      }
      default:
        return null;
    }
  });
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
});

describe("user message actions", () => {
  it("copies that message's text", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "コピー" }));
    await vi.waitFor(() => {
      expect(mockWriteText).toHaveBeenCalledWith("最初の質問");
    });
  });

  it("reuses the shown prompt on resend and disables resend while generating", async () => {
    await renderChat();
    const resend = screen.getByRole("button", { name: "再送" }) as HTMLButtonElement;
    expect(resend.disabled).toBe(false);
    fireEvent.click(resend);
    await screen.findByText("生成中…");
    expect(sendCalls()).toEqual([
      [
        "llm_send",
        { threadId: "thread-a", content: "最初の質問", webSearch: false, reuse: true },
      ],
    ]);
    expect(screen.getAllByText("最初の質問")).toHaveLength(1);
    const during = screen.getAllByRole("button", { name: "再送" }) as HTMLButtonElement[];
    expect(during).toHaveLength(1);
    expect(during.every((button) => button.disabled)).toBe(true);
    const copies = screen.getAllByRole("button", { name: "コピー" }) as HTMLButtonElement[];
    expect(copies.length).toBeGreaterThanOrEqual(1);
    expect(copies.every((button) => button.disabled)).toBe(false);
  });

  it("copies the whole answer, a heading section, and a code block", async () => {
    messagesA = [
      originalUser,
      {
        id: "a-copy",
        threadId: "thread-a",
        role: "assistant",
        content: "## 結論\n解除できます。\n\n```\nprint(1)\n```\n",
        createdAt: 2,
      },
    ];
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "回答をコピー" }));
    fireEvent.click(screen.getByRole("button", { name: "結論をコピー" }));
    fireEvent.click(screen.getByRole("button", { name: "コードをコピー" }));
    expect(mockWriteText).toHaveBeenCalledWith("## 結論\n解除できます。\n\n```\nprint(1)\n```\n");
    expect(mockWriteText).toHaveBeenCalledWith("## 結論\n解除できます。\n\n```\nprint(1)\n```");
    expect(mockWriteText).toHaveBeenCalledWith("print(1)");
    fireEvent.click(screen.getByRole("button", { name: "コピー" }));
    expect(mockWriteText).toHaveBeenCalledWith("最初の質問");
  });

  it("collapses a long prompt and still copies the full text", async () => {
    const long = Array.from({ length: 7 }, (_, index) => `行${index}`).join("\n");
    messagesA = [{ ...originalUser, content: long }];
    await renderChat();
    expect(screen.getByRole("button", { name: "全部表示" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "短く表示" })).toBeNull();
    expect(document.querySelector(".chat-user-prompt.is-collapsed")?.textContent).toBe(long);
    fireEvent.click(screen.getByRole("button", { name: "全部表示" }));
    expect(screen.getByRole("button", { name: "短く表示" })).toBeTruthy();
    expect(document.querySelector(".chat-user-prompt.is-collapsed")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "コピー" }));
    expect(mockWriteText).toHaveBeenCalledWith(long);
    fireEvent.click(screen.getByRole("button", { name: "短く表示" }));
    expect(screen.getByRole("button", { name: "全部表示" })).toBeTruthy();
  });

  it("leaves a short prompt without the toggle", async () => {
    await renderChat();
    expect(screen.queryByRole("button", { name: "全部表示" })).toBeNull();
    expect(screen.queryByRole("button", { name: "短く表示" })).toBeNull();
  });
});

describe("background generation", () => {
  it("routes deltas to the originating thread and keeps send disabled elsewhere", async () => {
    await renderChat();
    await screen.findByText(meterA);
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "途中の回答");
    await screen.findByText("途中の回答");
    const origin = document.querySelector('[data-thread-id="thread-a"]');
    const other = document.querySelector('[data-thread-id="thread-b"]');
    expect(origin?.textContent).toContain("生成中");
    expect(other?.textContent ?? "").not.toContain("生成中");

    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    await screen.findByText("別スレッドの発言");
    expect(screen.queryByText("途中の回答")).toBeNull();
    expect(screen.queryByText("生成中…")).toBeNull();
    expect(document.querySelector('[data-thread-id="thread-a"]')?.textContent).toContain("生成中");
    const box = screen.getByPlaceholderText(
      "メッセージを入力（Enter で送信、Shift+Enter で改行）",
    );
    fireEvent.change(box, { target: { value: "別の送信" } });
    expect((screen.getByRole("button", { name: "送信" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
    fireEvent.keyDown(box, { key: "Enter" });
    expect(sendCalls()).toHaveLength(1);
    expect(mockInvoke.mock.calls.some((call) => call[0] === "llm_cancel")).toBe(false);
    expect((screen.getByRole("button", { name: "再送" }) as HTMLButtonElement).disabled).toBe(true);

    await emitDelta("thread-a", "の続き");
    await emitDelta("thread-b", "混線");
    expect(screen.queryByText("途中の回答")).toBeNull();
    expect(screen.queryByText("混線")).toBeNull();
    await screen.findByText(meterB);
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 350));
    });
    expect(screen.getByText(meterB)).toBeTruthy();
    expect(screen.queryByText(meterA)).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "契約の相談" }));
    await screen.findByText("途中の回答の続き");
    expect(screen.queryByText("別スレッドの発言")).toBeNull();
    expect(screen.queryByText("混線")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    await screen.findByText("別スレッドの発言");
    await act(async () => {
      releaseSend();
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(screen.queryByText("完成した回答")).toBeNull();
    expect(screen.getByText("別スレッドの発言")).toBeTruthy();
    // The meter waits 200ms after a thread switch. A fixed 50ms pause loses that race.
    expect(await screen.findByText(meterB)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "契約の相談" }));
    await screen.findByText("完成した回答");
    expect(screen.getAllByText("最初の質問")).toHaveLength(1);
    expect(screen.queryByText("別スレッドの発言")).toBeNull();
    expect(screen.queryByText("生成中…")).toBeNull();
  }, 15000);

  it("honors an external thread switch while a reply is generating", async () => {
    let active = threadA;
    const previous = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "llm_get_active_thread") return active;
      if (cmd === "llm_set_active_thread") {
        active = args?.id === threadB.id ? threadB : threadA;
        return active;
      }
      return previous?.(cmd, args);
    });
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    active = threadB;
    const shown = listeners.get("chat-window-shown");
    if (!shown) throw new Error("chat-window-shown is not listening");
    await act(async () => {
      shown({ payload: {} });
    });
    expect(await screen.findByText("別スレッドの発言")).toBeTruthy();
    expect(screen.queryByText("生成中…")).toBeNull();
    expect(document.querySelector('[data-thread-id="thread-a"]')?.textContent).toContain("生成中");
    expect(mockInvoke.mock.calls.some((call) => call[0] === "llm_cancel")).toBe(false);
    await act(async () => {
      releaseSend();
    });
  });

  it("lists a newly created thread after an external send while generating", async () => {
    const threadC = {
      id: "thread-c",
      title: "新しい会話",
      pathPrefix: "",
      noteId: "",
      sortOrder: -1,
      createdAt: 3,
      updatedAt: 3,
    };
    let active = threadA;
    let listed = [threadA, threadB];
    const previous = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "llm_list_threads") return listed.map((row) => ({ ...row }));
      if (cmd === "llm_get_active_thread") return active;
      if (cmd === "llm_set_active_thread") {
        active = args?.id === threadC.id ? threadC : args?.id === threadB.id ? threadB : threadA;
        return active;
      }
      if (cmd === "llm_list_messages" && args?.threadId === threadC.id) return [];
      return previous?.(cmd, args);
    });
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    listed = [threadC, threadA, threadB];
    active = threadC;
    const sources = listeners.get("llm-sources-updated");
    const shown = listeners.get("chat-window-shown");
    if (!sources) throw new Error("llm-sources-updated is not listening");
    if (!shown) throw new Error("chat-window-shown is not listening");
    await act(async () => {
      sources({ payload: { threadId: threadC.id } });
      shown({ payload: {} });
    });
    expect(await screen.findByRole("button", { name: "新しい会話" })).toBeTruthy();
    expect(document.querySelector('[data-thread-id="thread-c"]')).toBeTruthy();
    expect(document.querySelector('[data-thread-id="thread-a"]')?.textContent).toContain("生成中");
    expect(mockInvoke.mock.calls.some((call) => call[0] === "llm_cancel")).toBe(false);
    await act(async () => {
      releaseSend();
    });
  });
});

describe("instructions", () => {
  it("hides legacy quick messages already stored in the thread", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-quick",
        threadId: "thread-a",
        role: "assistant",
        content: "確認します。",
        kind: "quick",
        createdAt: 2,
      },
      {
        id: "m-answer",
        threadId: "thread-a",
        role: "assistant",
        content: "完成した回答",
        createdAt: 3,
      },
    ];
    await renderChat();
    expect(screen.queryByText("確認します。")).toBeNull();
    expect(screen.getByText("完成した回答")).toBeTruthy();
  });

  it("keeps the summary anchor when throughId points at a legacy quick row", async () => {
    const threadWithSummary = {
      ...threadA,
      summary: "2024年3月の要点です。",
      summaryThroughId: "m-quick",
    };
    const invokeImpl = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      switch (cmd) {
        case "llm_list_threads":
          return [threadWithSummary, threadB];
        case "llm_get_active_thread":
          return threadWithSummary;
        default:
          return invokeImpl?.(cmd, args);
      }
    });
    messagesA = [
      originalUser,
      {
        id: "m-quick",
        threadId: "thread-a",
        role: "assistant",
        content: "確認します。",
        kind: "quick",
        createdAt: 2,
      },
      {
        id: "m-answer",
        threadId: "thread-a",
        role: "assistant",
        content: "完成した回答",
        createdAt: 3,
      },
    ];
    await renderChat();
    expect(screen.queryByText("確認します。")).toBeNull();
    expect(screen.getByText(SUMMARY_TITLE)).toBeTruthy();
    expect(screen.getByText("2024年3月の要点です。")).toBeTruthy();
  });

  it("queues an instruction from the composer without a second send", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "結論を先に書いて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    expect(sendCalls()).toHaveLength(1);
    expect(mockInvoke).toHaveBeenCalledWith("llm_steer", {
      threadId: "thread-a",
      content: "結論を先に書いて",
    });
    const bubble = screen.getByText("結論を先に書いて").closest("article");
    expect(bubble?.classList.contains("chat-msg")).toBe(true);
    expect(bubble?.classList.contains("user")).toBe(true);
    expect(bubble?.classList.contains("is-pending")).toBe(true);
    expect(screen.queryByText(/追加の指示/)).toBeNull();
    expect(screen.queryByText("未反映")).toBeNull();
    expect(screen.queryByText("次の区切りで反映")).toBeNull();
    expect(screen.getAllByText("最初の質問")).toHaveLength(1);
    expect(box.value).toBe("");
    const resends = screen.getAllByRole("button", { name: "再送" }) as HTMLButtonElement[];
    expect(resends).toHaveLength(2);
    expect(resends.every((button) => button.disabled)).toBe(true);
  });

  function articleLabels() {
    return [...document.querySelectorAll(".chat-log-content article")].map((article) => {
      const body = article.querySelector(".chat-msg-body")?.textContent ?? "";
      const role = article.classList.contains("user") ? "user" : "assistant";
      return `${role}:${body}`;
    });
  }

  it("keeps an instruction where it was sent, with the later answer below it", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "途中の答え");
    await screen.findByText("途中の答え");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "結論を先に書いて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    const at = (snippet: string) =>
      articleLabels().findIndex((label) => label.includes(snippet));
    expect(at("途中の答え")).toBeGreaterThan(at("最初の質問"));
    expect(at("結論を先に書いて")).toBeGreaterThan(at("途中の答え"));
    expect(
      screen.getByText("結論を先に書いて").closest("article")?.classList.contains("is-pending"),
    ).toBe(true);

    await emitDelta("thread-a", "結論を先に書いて", "steer-applied");
    await emitDelta("thread-a", "", "reset");
    await emitDelta("thread-a", "反映した答え");
    await screen.findByText("反映した答え");
    const during = [at("途中の答え"), at("結論を先に書いて"), at("反映した答え")];
    expect(during.every((index) => index >= 0)).toBe(true);
    expect(during[0]).toBeLessThan(during[1]);
    expect(during[1]).toBeLessThan(during[2]);
    expect(
      screen.getByText("結論を先に書いて").closest("article")?.classList.contains("is-pending"),
    ).toBe(false);

    finishMessages = [
      originalUser,
      {
        id: "m-before",
        threadId: "thread-a",
        role: "assistant",
        content: "途中の答え",
        createdAt: 2,
      },
      {
        id: "m-steer",
        threadId: "thread-a",
        role: "user",
        content: "結論を先に書いて",
        createdAt: 3,
      },
      {
        id: "m-after",
        threadId: "thread-a",
        role: "assistant",
        content: "反映した答え",
        createdAt: 4,
      },
    ];
    await act(async () => {
      releaseSend();
    });
    await screen.findByText("反映した答え");
    const after = [at("途中の答え"), at("結論を先に書いて"), at("反映した答え")];
    expect(after[0]).toBeLessThan(after[1]);
    expect(after[1]).toBeLessThan(after[2]);
    expect(screen.getAllByText("途中の答え")).toHaveLength(1);
    expect(screen.getAllByText("結論を先に書いて")).toHaveLength(1);
    expect(screen.getAllByText("反映した答え")).toHaveLength(1);
  });

  it("shows a taken-in instruction once after leaving the conversation and coming back", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "途中の答え");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "結論を先に書いて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await emitDelta("thread-a", "結論を先に書いて", "steer-applied");
    await emitDelta("thread-a", "反映した答え");
    messagesA = [
      originalUser,
      {
        id: "m-before",
        threadId: "thread-a",
        role: "assistant",
        content: "途中の答え",
        createdAt: 2,
      },
      {
        id: "m-steer",
        threadId: "thread-a",
        role: "user",
        content: "結論を先に書いて",
        createdAt: 3,
      },
    ];
    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    await screen.findByText("別スレッドの発言");
    fireEvent.click(screen.getByRole("button", { name: "契約の相談" }));
    await screen.findByText("反映した答え");
    expect(screen.getAllByText("結論を先に書いて")).toHaveLength(1);
    expect(screen.getAllByText("途中の答え")).toHaveLength(1);
    expect(screen.getAllByText("反映した答え")).toHaveLength(1);
    const back = [
      articleLabels().findIndex((label) => label.includes("途中の答え")),
      articleLabels().findIndex((label) => label.includes("結論を先に書いて")),
      articleLabels().findIndex((label) => label.includes("反映した答え")),
    ];
    expect(back[0]).toBeLessThan(back[1]);
    expect(back[1]).toBeLessThan(back[2]);
  });

  function atInLog(snippet: string) {
    return (document.querySelector(".chat-log-content")?.textContent ?? "").indexOf(snippet);
  }

  it("keeps thinking above a taken-in instruction", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "考え", "reasoning");
    await emitDelta("thread-a", "途中の答え");
    await screen.findByText("途中の答え");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "結論を先に書いて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await emitDelta("thread-a", "結論を先に書いて", "steer-applied");
    await emitDelta("thread-a", "反映した答え");
    await screen.findByText("反映した答え");
    const thought = atInLog("考え");
    const before = atInLog("途中の答え");
    const steer = atInLog("結論を先に書いて");
    const after = atInLog("反映した答え");
    expect(thought).toBeGreaterThan(-1);
    expect(thought).toBeLessThan(before);
    expect(before).toBeLessThan(steer);
    expect(steer).toBeLessThan(after);
    finishMessages = [
      originalUser,
      {
        id: "m-before",
        threadId: "thread-a",
        role: "assistant",
        content: "途中の答え",
        reasoning: "考え",
        createdAt: 3,
      },
      {
        id: "m-steer",
        threadId: "thread-a",
        role: "user",
        content: "結論を先に書いて",
        createdAt: 4,
      },
      {
        id: "m-after",
        threadId: "thread-a",
        role: "assistant",
        content: "反映した答え",
        createdAt: 5,
      },
    ];
    await act(async () => {
      releaseSend();
    });
    await screen.findByText("反映した答え");
    const saved = [atInLog("確認します。"), atInLog("考え"), atInLog("途中の答え"), atInLog("結論を先に書いて"), atInLog("反映した答え")];
    expect(saved[0]).toBeLessThan(saved[1]);
    expect(saved[1]).toBeLessThan(saved[2]);
    expect(saved[2]).toBeLessThan(saved[3]);
    expect(saved[3]).toBeLessThan(saved[4]);
  });

  function visibleAnswerTexts() {
    return [...document.querySelectorAll(".chat-log-content article.chat-msg.assistant")]
      .filter((article) => !article.classList.contains("process"))
      .map((article) => article.querySelector(".chat-msg-body")?.textContent ?? "");
  }

  it("shows a tool round's saved text as a visible answer before the steer", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "調べています。");
    await screen.findByText("調べています。");
    await emitDelta("thread-a", "search_index…", "tool");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "結論を先に書いて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await emitDelta("thread-a", "結論を先に書いて", "steer-applied");
    await emitDelta("thread-a", "結論は解除できます。");
    await screen.findByText("結論は解除できます。");
    const liveAnswers = visibleAnswerTexts();
    const liveBefore = liveAnswers.findIndex((text) => text.includes("調べています。"));
    const liveAfter = liveAnswers.findIndex((text) => text.includes("結論は解除できます。"));
    expect(liveBefore).toBeGreaterThan(-1);
    expect(liveBefore).toBeLessThan(liveAfter);
    expect(document.querySelector(".chat-process-aside")?.textContent ?? "").not.toContain(
      "調べています。",
    );
    const steerAt = atInLog("結論を先に書いて");
    expect(atInLog("調べています。")).toBeLessThan(steerAt);
    expect(steerAt).toBeLessThan(atInLog("結論は解除できます。"));
    finishMessages = [
      originalUser,
      {
        id: "m-tool-answer",
        threadId: "thread-a",
        role: "assistant",
        content: "調べています。",
        toolCalls: JSON.stringify([{ function: { name: "search_index" } }]),
        createdAt: 2,
      },
      {
        id: "m-tool",
        threadId: "thread-a",
        role: "tool",
        content: "見つかった条文",
        toolName: "search_index",
        createdAt: 3,
      },
      {
        id: "m-steer",
        threadId: "thread-a",
        role: "user",
        content: "結論を先に書いて",
        createdAt: 4,
      },
      {
        id: "m-after",
        threadId: "thread-a",
        role: "assistant",
        content: "結論は解除できます。",
        createdAt: 5,
      },
    ];
    await act(async () => {
      releaseSend();
    });
    await screen.findByText("結論は解除できます。");
    const savedAnswers = visibleAnswerTexts();
    const savedBefore = savedAnswers.findIndex((text) => text.includes("調べています。"));
    const savedAfter = savedAnswers.findIndex((text) => text.includes("結論は解除できます。"));
    expect(savedBefore).toBeGreaterThan(-1);
    expect(savedBefore).toBeLessThan(savedAfter);
    const savedSteer = atInLog("結論を先に書いて");
    expect(atInLog("調べています。")).toBeLessThan(savedSteer);
    expect(savedSteer).toBeLessThan(atInLog("結論は解除できます。"));
  });

  it("shows two revision steers as one row, with both answers below", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "最初の答え");
    await screen.findByText("最初の答え");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "一つ目" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    fireEvent.change(box, { target: { value: "二つ目" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await emitDelta("thread-a", "最初の答え", "steer-hold");
    await emitDelta("thread-a", "", "reset");
    await emitDelta("thread-a", "書き直した答え");
    await screen.findByText("書き直した答え");
    expect(atInLog("一つ目")).toBeLessThan(atInLog("書き直した答え"));
    await emitDelta("thread-a", "最初の答え", "steer-after");
    await emitDelta("thread-a", "一つ目", "steer-applied");
    await emitDelta("thread-a", "二つ目", "steer-applied");
    const steer = [...document.querySelectorAll("article.chat-msg.user")].find((article) => {
      const body = article.querySelector(".chat-msg-body")?.textContent ?? "";
      return body.includes("一つ目") && body.includes("二つ目");
    });
    expect(steer?.classList.contains("user")).toBe(true);
    expect(atInLog("一つ目")).toBeLessThan(atInLog("最初の答え"));
    expect(atInLog("最初の答え")).toBeLessThan(atInLog("書き直した答え"));
    expect(steer?.textContent).toContain("二つ目");
  });

  it("keeps the question and steers in the order they were sent", async () => {
    function promptTexts() {
      return [...document.querySelectorAll("article.chat-msg.user .chat-msg-body")].map(
        (node) => node.textContent ?? "",
      );
    }
    function promptOrder(texts: string[]) {
      const flat = promptTexts().join("\n");
      let cursor = -1;
      for (const text of texts) {
        const at = flat.indexOf(text, cursor + 1);
        expect(at).toBeGreaterThan(cursor);
        cursor = at;
      }
    }

    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "一つ目" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    fireEvent.change(box, { target: { value: "二つ目" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    promptOrder(["最初の質問", "一つ目", "二つ目"]);

    await emitDelta("thread-a", "最初の答え", "steer-hold");
    await emitDelta("thread-a", "", "reset");
    await emitDelta("thread-a", "書き直した答え");
    await screen.findByText("書き直した答え");
    await emitDelta("thread-a", "最初の答え", "steer-after");
    await emitDelta("thread-a", "一つ目", "steer-applied");
    await emitDelta("thread-a", "二つ目", "steer-applied");
    promptOrder(["最初の質問", "一つ目", "二つ目"]);

    finishMessages = [
      originalUser,
      {
        id: "m-steers",
        threadId: "thread-a",
        role: "user",
        content: "一つ目\n二つ目",
        createdAt: 2,
      },
      {
        id: "m-a1",
        threadId: "thread-a",
        role: "assistant",
        content: "最初の答え",
        createdAt: 3,
      },
      {
        id: "m-a2",
        threadId: "thread-a",
        role: "assistant",
        content: "書き直した答え",
        createdAt: 4,
      },
    ];
    await act(async () => {
      releaseSend();
    });
    await screen.findByText("書き直した答え");
    promptOrder(["最初の質問", "一つ目", "二つ目"]);
    expect(screen.getAllByText("最初の質問")).toHaveLength(1);
    expect(screen.getAllByText((_, node) => node?.textContent === "一つ目\n二つ目")).toHaveLength(1);
  });

  it("shows a revision under the steer, with the earlier answer between them", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "最初の答え");
    await screen.findByText("最初の答え");
    await emitDelta("thread-a", "", "reset");
    await emitDelta("thread-a", "書き直した答え");
    await screen.findByText("書き直した答え");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "短くして" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await emitDelta("thread-a", "最初の答え", "steer-after");
    await emitDelta("thread-a", "短くして", "steer-applied");
    const steer = atInLog("短くして");
    const earlier = atInLog("最初の答え");
    const revised = atInLog("書き直した答え");
    expect(steer).toBeLessThan(earlier);
    expect(earlier).toBeLessThan(revised);
  });

  it("still shows a steer that repeats the question", async () => {
    await renderChat();
    const box = screen.getByPlaceholderText(
      "メッセージを入力（Enter で送信、Shift+Enter で改行）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "同じ文" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await screen.findByText("生成中…");
    const during = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(during, { target: { value: "同じ文" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await emitDelta("thread-a", "同じ文", "steer-applied");
    expect(screen.getAllByText("同じ文")).toHaveLength(2);
    const bubble = screen.getAllByText("同じ文")[1]?.closest("article");
    expect(bubble?.classList.contains("user")).toBe(true);
    expect(bubble?.classList.contains("is-pending")).toBe(false);
  });

  it("shows an instruction at full opacity once the model takes it in", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "結論を先に書いて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    fireEvent.change(box, { target: { value: "短くして" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    await emitDelta("thread-a", "結論を先に書いて", "steer-applied");
    const taken = screen.getByText("結論を先に書いて").closest("article");
    const waiting = screen.getByText("短くして").closest("article");
    expect(taken?.classList.contains("is-pending")).toBe(false);
    expect(taken?.classList.contains("user")).toBe(true);
    expect(waiting?.classList.contains("is-pending")).toBe(true);
    expect(screen.queryByText("未反映")).toBeNull();
    expect(screen.getByText("生成中…")).toBeTruthy();
  });

  it("labels an instruction the generation ended without applying", async () => {
    finishMessages = [
      originalUser,
      {
        id: "m-miss",
        threadId: "thread-a",
        role: "user",
        content: "結論を先に書いて",
        createdAt: 4,
        kind: "unapplied",
      },
    ];
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "結論を先に書いて" } });
    fireEvent.click(screen.getByRole("button", { name: "送信" }));
    expect(screen.getByText("結論を先に書いて").closest("article")?.classList.contains("is-pending")).toBe(
      true,
    );
    await act(async () => {
      releaseSend();
    });
    const kept = await screen.findByText("未反映");
    const bubble = screen.getByText("結論を先に書いて").closest("article");
    expect(bubble?.contains(kept)).toBe(true);
    expect(bubble?.classList.contains("is-pending")).toBe(false);
    expect(screen.queryByText("生成中…")).toBeNull();
    const resends = screen.getAllByRole("button", { name: "再送" }) as HTMLButtonElement[];
    const resend = resends[resends.length - 1];
    expect(resend.disabled).toBe(false);
    fireEvent.click(resend);
    const calls = sendCalls();
    expect(calls[calls.length - 1]).toEqual([
      "llm_send",
      { threadId: "thread-a", content: "結論を先に書いて", webSearch: false, reuse: true },
    ]);
  });
});

describe("foreign character notice", () => {
  it("shows glyphs from the reply and leaves the text, ignoring reasoning", async () => {
    messagesA = [
      originalUser,
      {
        id: "a-foreign",
        threadId: "thread-a",
        role: "assistant",
        content: "这问条款。",
        reasoning: "Привет",
        createdAt: 2,
      },
    ];
    await renderChat();
    expect(screen.getByText("这问条款。")).toBeTruthy();
    expect(screen.getByText("日本語で用いない文字: 这、问").textContent).toBe(
      "日本語で用いない文字: 这、问",
    );
    expect(screen.getByText("日本語で用いない文字: 这、问").textContent).not.toContain("П");
    expect(screen.queryByRole("button", { name: "元の回答を見る" })).toBeNull();
  });

  it("underlines mapped characters and keeps the original reply", async () => {
    messagesA = [
      originalUser,
      {
        id: "a-fixed",
        threadId: "thread-a",
        role: "assistant",
        content: "現在は기타です。",
        originalContent: "现在は기타です。",
        scriptFix: JSON.stringify({
          fixes: [{ at: 0, from: "现", to: "現" }],
          rewritten: true,
        }),
        createdAt: 2,
      },
    ];
    await renderChat();
    expect(screen.getByText("现→現 など1か所を直しました")).toBeTruthy();
    expect(screen.getByText("AIが外国文字を含む部分を書き直しました")).toBeTruthy();
    expect(screen.getByText("日本語で用いない文字: 기、타")).toBeTruthy();
    expect(document.querySelector(".chat-han-fix")?.textContent).toBe("現");
    expect(document.querySelector(".chat-msg.assistant .chat-msg-body")?.textContent).toContain(
      "現在は기타です。",
    );
    expect(screen.queryByText("现在は기타です。")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "元の回答を見る" }));
    expect(screen.getByText("现在は기타です。")).toBeTruthy();
  });

  it("says the rewrite was stopped and still warns about residue", async () => {
    messagesA = [
      originalUser,
      {
        id: "a-stopped",
        threadId: "thread-a",
        role: "assistant",
        content: "現在は기타です。",
        originalContent: "现在は기타です。",
        scriptFix: JSON.stringify({
          fixes: [{ at: 0, from: "现", to: "現" }],
          rewritten: false,
          rewriteStopped: true,
        }),
        createdAt: 2,
      },
    ];
    await renderChat();
    expect(screen.getByText("書き直しを中止しました")).toBeTruthy();
    expect(screen.getByText("日本語で用いない文字: 기、타")).toBeTruthy();
    expect(screen.queryByText("生成を停止しました。")).toBeNull();
    expect(screen.queryByText("AIが外国文字を含む部分を書き直しました")).toBeNull();
  });

  it("hides the warning when the user asked for a translation", async () => {
    messagesA = [
      { ...originalUser, content: "中国語に訳して" },
      {
        id: "a-translate",
        threadId: "thread-a",
        role: "assistant",
        content: "这个合同现在生效",
        scriptFix: JSON.stringify({ fixes: [], rewritten: false, suppressWarning: true }),
        createdAt: 2,
      },
    ];
    await renderChat();
    expect(screen.queryByText(/日本語で用いない文字/)).toBeNull();
    expect(screen.getByText("这个合同现在生效")).toBeTruthy();
  });

  it("shows the notice while streaming and does not scan reasoning", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitDelta("thread-a", "Привет", "reasoning");
    expect(screen.queryByText(/日本語で用いない文字/)).toBeNull();
    await emitDelta("thread-a", "这问");
    const notice = screen.getByText("日本語で用いない文字: 这、问");
    expect(notice.textContent).not.toContain("П");
    expect(await screen.findByText("这问")).toBeTruthy();
  });
});

describe("scroll follow during generation", () => {
  const jump = () => screen.queryByRole("button", { name: "↓最新へ" });

  async function startPinnedLog() {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, { scrollHeight: 800, clientHeight: 120 });
    await emitDelta("thread-a", "底");
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
    return { log, box };
  }

  function earlierLongAnswer() {
    return (
      "冒頭の結論です。\n\n## 検討\n検討の本文です。\n\n## 根拠\n根拠の本文です。\n" +
      "あ".repeat(400)
    );
  }

  async function startPinnedLongAnswer() {
    messagesA = [
      originalUser,
      {
        id: "m-old",
        threadId: "thread-a",
        role: "assistant",
        content: earlierLongAnswer(),
        createdAt: 2,
      },
    ];
    const pinned = await startPinnedLog();
    expect(screen.getByText(/冒頭の結論です/)).toBeTruthy();
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByText(/根拠の本文です/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "すべて開く" })).toBeNull();
    expect(screen.queryByRole("button", { name: "検討 開く" })).toBeNull();
    return pinned;
  }

  it("stops following when scrolled up, resumes at the bottom, and the button jumps back", async () => {
    const { log, box } = await startPinnedLog();
    const bottom = box.maxTop();

    log.scrollTop = 0;
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    await emitDelta("thread-a", "一行");
    expect(log.scrollTop).toBe(0);

    log.scrollTop = bottom;
    fireEvent.scroll(log);
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "つづき");
    expect(log.scrollTop).toBe(bottom);

    log.scrollTop = 0;
    fireEvent.scroll(log);
    fireEvent.click(screen.getByRole("button", { name: "↓最新へ" }));
    expect(log.scrollTop).toBe(bottom);
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "さらに");
    expect(log.scrollTop).toBe(bottom);
  });

  it("keeps following when reasoning, a tool hint, or a reset shrinks the log", async () => {
    const { log, box } = await startPinnedLog();

    await emitDelta("thread-a", "考えている", "reasoning");
    await waitFor(() => expect(screen.queryByText("生成中…")).toBeNull());
    box.resize({ scrollHeight: 760 });
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "続き", "reasoning");
    expect(log.scrollTop).toBe(box.maxTop());

    await emitDelta("thread-a", "search_index…", "tool");
    box.resize({ scrollHeight: 720 });
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "本文");
    expect(log.scrollTop).toBe(box.maxTop());

    await emitDelta("thread-a", "", "reset");
    box.resize({ scrollHeight: 680 });
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "再開");
    expect(log.scrollTop).toBe(box.maxTop());
  });

  it("keeps following a short log when the wheel cannot move it", async () => {
    const { log, box } = await startPinnedLog();
    box.resize({ scrollHeight: 80, clientHeight: 120 });
    expect(log.scrollTop).toBe(0);
    fireEvent.wheel(log, { deltaY: -40 });
    expect(jump()).toBeNull();
    box.resize({ scrollHeight: 400 });
    await emitDelta("thread-a", "伸びた");
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
  });

  it("keeps following when ArrowUp does not move the log", async () => {
    const { log, box } = await startPinnedLog();
    fireEvent.keyDown(document.body, { key: "ArrowUp" });
    expect(log.scrollTop).toBe(box.maxTop());
    await emitDelta("thread-a", "続く");
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
  });

  it("stays stopped after scrolling up 16px and then 1px down", async () => {
    const { log, box } = await startPinnedLog();
    const bottom = box.maxTop();
    log.scrollTop = bottom - 16;
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    log.scrollTop = bottom - 15;
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    await emitDelta("thread-a", "止まっている");
    expect(log.scrollTop).toBe(bottom - 15);
  });

  it("keeps following when the window grows while the log is at the bottom", async () => {
    const { log, box } = await startPinnedLog();
    box.resize({ clientHeight: 200 });
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "広い");
    expect(log.scrollTop).toBe(box.maxTop());
  });

  it("stops on an 8px upward step and on an arrow key that moves the log", async () => {
    const { log, box } = await startPinnedLog();
    const bottom = box.maxTop();
    log.scrollTop = bottom - 8;
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    await emitDelta("thread-a", "タッチパッド");
    expect(log.scrollTop).toBe(bottom - 8);

    fireEvent.click(screen.getByRole("button", { name: "↓最新へ" }));
    expect(log.scrollTop).toBe(box.maxTop());
    await act(async () => {});
    log.scrollTop = box.maxTop() - 16;
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    await emitDelta("thread-a", "矢印");
    expect(log.scrollTop).toBe(box.maxTop() - 16);
  });

  it("pins after streamed text grows late, and stays put when follow is off", async () => {
    const { log, box } = await startPinnedLog();
    const content = log.querySelector(".chat-log-content");
    if (!(content instanceof HTMLElement)) throw new Error("log content missing");
    const oldBottom = log.scrollTop;
    vi.useFakeTimers();
    await emitDelta("thread-a", `${"新しい行\n".repeat(12)}末尾`);
    expect(log.scrollTop).toBe(oldBottom);
    await act(async () => {
      vi.advanceTimersByTime(50);
    });
    box.setScrollHeight(box.scrollHeight() + 285);
    const live = log.querySelector(".chat-msg.assistant.streaming");
    if (!(live instanceof HTMLElement)) throw new Error("streaming message missing");
    Object.defineProperty(live, "offsetHeight", {
      configurable: true,
      get: () => box.scrollHeight(),
    });
    notifyContentResize(content, box.scrollHeight());
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
    await act(async () => {});

    log.scrollTop = box.maxTop() - 40;
    fireEvent.scroll(log);
    const parked = log.scrollTop;
    expect(jump()).toBeTruthy();
    await emitDelta("thread-a", `${"さらに\n".repeat(25)}下`);
    await act(async () => {
      vi.advanceTimersByTime(50);
    });
    box.setScrollHeight(box.scrollHeight() + 621);
    notifyContentResize(content, box.scrollHeight());
    expect(log.scrollTop).toBe(parked);
  });

  it("does not move when finished thinking is opened while following", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-asst",
        threadId: "thread-a",
        role: "assistant",
        content: "回答です",
        reasoning: "隠れた思考です",
        createdAt: 2,
      },
    ];
    render(<Chat />);
    const summary = await screen.findByText("処理の過程（思考 1回）");
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, { scrollHeight: 800, clientHeight: 120 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    const parked = log.scrollTop;
    fireEvent.click(summary);
    box.setScrollHeight(box.scrollHeight() + 180);
    const content = log.querySelector(".chat-log-content");
    if (!(content instanceof HTMLElement)) throw new Error("log content missing");
    notifyContentResize(content, box.scrollHeight());
    expect(log.scrollTop).toBe(parked);
    expect(screen.queryByRole("button", { name: "↓最新へ" })).toBeNull();
  });

  it("does not jump after thinking is open when the viewport shrinks or grows", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-asst",
        threadId: "thread-a",
        role: "assistant",
        content: "回答です",
        reasoning: "隠れた思考です",
        createdAt: 2,
      },
    ];
    render(<Chat />);
    const summary = await screen.findByText("処理の過程（思考 1回）");
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, { scrollHeight: 1200, clientHeight: 405 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    fireEvent.click(summary);
    box.setScrollHeight(box.scrollHeight() + 736);
    const content = log.querySelector(".chat-log-content");
    if (!(content instanceof HTMLElement)) throw new Error("log content missing");
    notifyContentResize(content, box.scrollHeight());
    const parked = log.scrollTop;
    expect(1200 + 736 - parked - 405).toBe(736);
    box.resize({ clientHeight: 377 });
    notifyLogResize();
    expect(log.scrollTop).toBe(parked);
    box.resize({ clientHeight: 700 });
    notifyLogResize();
    expect(log.scrollTop).toBe(parked);
  });

  it("pins when the composer grows and shrinks a finished thread's log", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-asst",
        threadId: "thread-a",
        role: "assistant",
        content: "回答です",
        createdAt: 2,
      },
    ];
    render(<Chat />);
    await screen.findByText("回答です");
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, { scrollHeight: 1186, clientHeight: 610 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    expect(log.scrollTop).toBe(576);
    box.resize({ clientHeight: 576 });
    expect(1186 - log.scrollTop - 576).toBe(34);
    notifyLogResize();
    expect(log.scrollTop).toBe(box.maxTop());
    expect(1186 - log.scrollTop - 576).toBe(0);
    expect(screen.queryByRole("button", { name: "↓最新へ" })).toBeNull();
  });

  it("pins when the window shrinks while following", async () => {
    const { log, box } = await startPinnedLog();
    box.resize({ scrollHeight: 1200, clientHeight: 400 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    expect(log.scrollTop).toBe(800);
    box.resize({ clientHeight: 240 });
    expect(1200 - log.scrollTop - 240).toBe(160);
    notifyLogResize();
    expect(log.scrollTop).toBe(box.maxTop());
    expect(1200 - log.scrollTop - 240).toBe(0);
  });

  it("does not jump when earlier thinking opens on a short stretched log", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-old",
        threadId: "thread-a",
        role: "assistant",
        content: "前の回答",
        reasoning: "前の思考",
        createdAt: 2,
      },
    ];
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, { scrollHeight: 400, clientHeight: 400 });
    log.scrollTop = 0;
    fireEvent.scroll(log);
    await emitDelta("thread-a", "底");
    expect(log.scrollTop).toBe(0);
    const content = log.querySelector(".chat-log-content");
    const live = log.querySelector(".chat-msg.assistant.streaming");
    if (!(content instanceof HTMLElement) || !(live instanceof HTMLElement)) {
      throw new Error("stretched log is missing");
    }
    let contentHeight = 400;
    let liveHeight = 48;
    Object.defineProperty(content, "offsetHeight", {
      configurable: true,
      get: () => contentHeight,
    });
    Object.defineProperty(live, "offsetHeight", {
      configurable: true,
      get: () => liveHeight,
    });
    notifyElementResize(live);
    liveHeight = 160;
    notifyElementResize(live);
    expect(log.scrollTop).toBe(0);
    expect(jump()).toBeNull();

    const parked = log.scrollTop;
    fireEvent.click(screen.getByText("処理の過程（思考 1回）"));
    contentHeight = 560;
    box.setScrollHeight(560);
    notifyElementResize(content);
    await act(async () => {});
    expect(log.scrollTop).toBe(parked);
    expect(jump()).toBeTruthy();
    box.setScrollHeight(640);
    await emitDelta("thread-a", "次のトークン");
    expect(log.scrollTop).toBe(parked);
    expect(jump()).toBeTruthy();
  });

  it("keeps following when an earlier diagram lays out during generation", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-diagram",
        threadId: "thread-a",
        role: "assistant",
        content: "回答です\n\n```mermaid\nflowchart LR\nA-->B\n```",
        createdAt: 2,
      },
    ];
    const { log, box } = await startPinnedLog();
    await screen.findByRole("button", { name: "図" });
    const content = log.querySelector(".chat-log-content");
    const live = log.querySelector(".chat-msg.assistant.streaming");
    if (!(content instanceof HTMLElement) || !(live instanceof HTMLElement)) {
      throw new Error("diagram log is missing");
    }
    let liveHeight = 80;
    Object.defineProperty(live, "offsetHeight", {
      configurable: true,
      get: () => liveHeight,
    });
    notifyElementResize(live);
    box.setScrollHeight(box.scrollHeight() + 197);
    fireEvent.click(screen.getByRole("button", { name: "ソース" }));
    fireEvent.click(screen.getByRole("button", { name: "図" }));
    await act(async () => {
      await Promise.resolve();
    });
    notifyContentResize(content, box.scrollHeight());
    expect(box.scrollHeight() - log.scrollTop - 120).toBe(0);
    expect(jump()).toBeNull();
    box.setScrollHeight(box.scrollHeight() + 40);
    await emitDelta("thread-a", "次のトークン");
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
  });

  it("keeps following when the log gets narrower during generation", async () => {
    const { log, box } = await startPinnedLog();
    box.setClientWidth(800);
    notifyLogResize();
    expect(log.scrollTop).toBe(box.maxTop());
    box.setClientWidth(560);
    box.setScrollHeight(box.scrollHeight() + 200);
    notifyLogResize();
    expect(box.scrollHeight() - log.scrollTop - log.clientHeight).toBe(0);
    expect(jump()).toBeNull();
    box.setScrollHeight(box.scrollHeight() + 30);
    await emitDelta("thread-a", "狭い");
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
  });

  it("keeps an earlier long answer fully visible while generation continues", async () => {
    await startPinnedLongAnswer();
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByText(/根拠の本文です/)).toBeTruthy();
    await emitDelta("thread-a", "次のトークン");
    expect(screen.getByText(/検討の本文です/)).toBeTruthy();
    expect(screen.getByText(/根拠の本文です/)).toBeTruthy();
  });

  it("keeps an earlier heading in place when its thinking is opened during generation", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-old",
        threadId: "thread-a",
        role: "assistant",
        content: "前の回答",
        reasoning: "前の思考",
        createdAt: 2,
      },
    ];
    const { log, box } = await startPinnedLog();
    const parked = log.scrollTop;
    notifyLogResize();
    fireEvent.click(screen.getByText("処理の過程（思考 1回）"));
    box.setScrollHeight(box.scrollHeight() + 426);
    const content = log.querySelector(".chat-log-content");
    if (!(content instanceof HTMLElement)) throw new Error("log content missing");
    notifyContentResize(content, box.scrollHeight());
    await act(async () => {});
    expect(log.scrollTop).toBe(parked);
    expect(jump()).toBeTruthy();
    await emitDelta("thread-a", "次のトークン");
    expect(log.scrollTop).toBe(parked);
  });

  it("does not resume when closing earlier thinking clamps onto the bottom", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-old",
        threadId: "thread-a",
        role: "assistant",
        content: "前の回答",
        reasoning: "前の思考",
        createdAt: 2,
      },
    ];
    const { log, box } = await startPinnedLog();
    expect(log.classList.contains("chat-log-no-anchor")).toBe(false);
    fireEvent.click(screen.getByText("処理の過程（思考 1回）"));
    box.resize({ scrollHeight: 1200 });
    await act(async () => {});
    expect(jump()).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "↓最新へ" }));
    await act(async () => {});
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
    expect(log.classList.contains("chat-log-no-anchor")).toBe(false);

    fireEvent.click(screen.getByText("処理の過程（思考 1回）"));
    box.resize({ scrollHeight: 800 });
    expect(800 - log.scrollTop - 120).toBe(0);
    expect(jump()).toBeTruthy();
    expect(log.classList.contains("chat-log-no-anchor")).toBe(true);
    const parked = log.scrollTop;
    box.setScrollHeight(box.scrollHeight() + 180);
    await emitDelta("thread-a", "次の段落");
    expect(log.scrollTop).toBe(parked);
    expect(jump()).toBeTruthy();
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    expect(log.classList.contains("chat-log-no-anchor")).toBe(true);

    fireEvent.wheel(log, { deltaY: 40 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    await act(async () => {});
    expect(jump()).toBeNull();
    expect(log.classList.contains("chat-log-no-anchor")).toBe(false);
    box.setScrollHeight(box.scrollHeight() + 40);
    await emitDelta("thread-a", "再開");
    expect(log.scrollTop).toBe(box.maxTop());
    expect(jump()).toBeNull();
  });

  it("drops the no-anchor class when generation ends and keeps the jump button", async () => {
    messagesA = [
      originalUser,
      {
        id: "m-old",
        threadId: "thread-a",
        role: "assistant",
        content: "前の回答",
        reasoning: "前の思考",
        createdAt: 2,
      },
    ];
    const { log } = await startPinnedLog();
    fireEvent.click(screen.getByText("処理の過程（思考 1回）"));
    await act(async () => {});
    expect(log.classList.contains("chat-log-no-anchor")).toBe(true);
    expect(jump()).toBeTruthy();
    const parked = log.scrollTop;
    await act(async () => {
      releaseSend();
    });
    await screen.findByText("完成した回答");
    expect(log.classList.contains("chat-log-no-anchor")).toBe(false);
    expect(jump()).toBeTruthy();
    expect(log.scrollTop).toBe(parked);
    log.scrollTop = Math.max(0, parked - 200);
    fireEvent.scroll(log);
    expect(log.classList.contains("chat-log-no-anchor")).toBe(false);
    expect(jump()).toBeTruthy();
    expect(log.scrollTop).toBe(Math.max(0, parked - 200));
  });

  it("resumes following when enlarging the window clamps onto the bottom", async () => {
    const { log, box } = await startPinnedLog();
    log.scrollTop = 500;
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    box.resize({ clientHeight: 400 });
    expect(log.scrollTop).toBe(400);
    expect(800 - log.scrollTop - 400).toBe(0);
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "続く");
    expect(log.scrollTop).toBe(box.maxTop());
  });

  it("resumes following when a reset shrinks content onto the bottom", async () => {
    const { log, box } = await startPinnedLog();
    log.scrollTop = 500;
    fireEvent.scroll(log);
    expect(jump()).toBeTruthy();
    box.resize({ scrollHeight: 520 });
    expect(log.scrollTop).toBe(400);
    expect(520 - log.scrollTop - 120).toBe(0);
    expect(jump()).toBeNull();
    await emitDelta("thread-a", "再開");
    expect(log.scrollTop).toBe(box.maxTop());
  });

  it("does not pin when the viewport shrinks while follow is off", async () => {
    const { log, box } = await startPinnedLog();
    box.resize({ scrollHeight: 1186, clientHeight: 610 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    await act(async () => {});
    log.scrollTop = box.maxTop() - 80;
    fireEvent.scroll(log);
    const parked = log.scrollTop;
    box.resize({ clientHeight: 576 });
    notifyLogResize();
    expect(log.scrollTop).toBe(parked);
  });
});

const finishedAnswer = {
  id: "m-asst",
  threadId: "thread-a",
  role: "assistant",
  content: "回答です\n\n```mermaid\nflowchart LR\nA-->B\n```",
  reasoning: "隠れた思考です",
  createdAt: 2,
};

describe("finished answer stays put", () => {
  async function openThinkingAwayFromBottom() {
    messagesA = [originalUser, finishedAnswer];
    render(<Chat />);
    const summary = await screen.findByText("処理の過程（思考 1回）");
    await screen.findByRole("button", { name: "図" });
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, { scrollHeight: 1200, clientHeight: 405 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    fireEvent.click(summary);
    box.setScrollHeight(box.scrollHeight() + 736);
    const content = log.querySelector(".chat-log-content");
    if (!(content instanceof HTMLElement)) throw new Error("log content missing");
    notifyContentResize(content, box.scrollHeight());
    const parked = log.scrollTop;
    expect(box.scrollHeight() - parked - log.clientHeight).toBe(736);
    return { log, box, parked };
  }

  async function reloadMessages() {
    const before = mockInvoke.mock.calls.filter((call) => call[0] === "llm_list_messages").length;
    await waitFor(() => {
      const after = mockInvoke.mock.calls.filter((call) => call[0] === "llm_list_messages").length;
      expect(after).toBeGreaterThan(before);
    });
    await act(async () => {});
  }

  it("does not jump when focus reloads the same messages", async () => {
    const { log, parked } = await openThinkingAwayFromBottom();
    const onFocus = focusHandlers[focusHandlers.length - 1];
    if (!onFocus) throw new Error("focus handler missing");
    const pending = reloadMessages();
    await act(async () => {
      onFocus({ payload: true });
    });
    await pending;
    expect(log.scrollTop).toBe(parked);
  });

  it("does not jump when sources update reloads the same messages", async () => {
    const { log, parked } = await openThinkingAwayFromBottom();
    const onSources = listeners.get("llm-sources-updated");
    if (!onSources) throw new Error("sources listener missing");
    const pending = reloadMessages();
    await act(async () => {
      onSources({ payload: { threadId: "thread-a" } });
    });
    await pending;
    expect(log.scrollTop).toBe(parked);
  });

  it("pins when a diagram grows after the log was at the bottom", async () => {
    messagesA = [originalUser, finishedAnswer];
    render(<Chat />);
    await screen.findByRole("button", { name: "図" });
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, { scrollHeight: 800, clientHeight: 120 });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    box.setScrollHeight(box.scrollHeight() + 58);
    fireEvent.click(screen.getByRole("button", { name: "ソース" }));
    fireEvent.click(screen.getByRole("button", { name: "図" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(800 + 58 - log.scrollTop - 120).toBe(0);
    expect(screen.queryByRole("button", { name: "↓最新へ" })).toBeNull();
  });

  it("pins when a narrower log reflows a finished thread that was at the bottom", async () => {
    messagesA = [originalUser, finishedAnswer];
    render(<Chat />);
    await screen.findByText("回答です");
    const log = document.querySelector(".chat-log");
    if (!(log instanceof HTMLElement)) throw new Error("chat log missing");
    const box = installLogGeometry(log, {
      scrollHeight: 914,
      clientHeight: 616,
      clientWidth: 800,
    });
    log.scrollTop = box.maxTop();
    fireEvent.scroll(log);
    notifyLogResize();
    expect(914 - log.scrollTop - 616).toBe(0);
    box.setClientWidth(560);
    box.setScrollHeight(1277);
    notifyLogResize();
    expect(1277 - log.scrollTop - 616).toBe(0);
    expect(screen.queryByRole("button", { name: "↓最新へ" })).toBeNull();
  });

  it("does not jump when a diagram lays out away from the bottom", async () => {
    const { log, parked } = await openThinkingAwayFromBottom();
    fireEvent.click(screen.getByRole("button", { name: "ソース" }));
    fireEvent.click(screen.getByRole("button", { name: "図" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(log.scrollTop).toBe(parked);
  });

  it("does not jump when a full-text chip reloads the same messages", async () => {
    sourcesA = [
      {
        id: "src-1",
        threadId: "thread-a",
        sortOrder: 0,
        origin: "attach",
        path: "C:\\case\\準備書面.pdf",
        title: "準備書面.pdf",
        paragraphId: "p1",
        body: "本文",
        query: "",
        createdAt: 1,
        grain: "unit",
      },
    ];
    const { log, parked } = await openThinkingAwayFromBottom();
    const pending = reloadMessages();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "準備書面.pdf" }));
    });
    await pending;
    expect(mockInvoke).toHaveBeenCalledWith(
      "llm_set_source_grain",
      expect.objectContaining({ id: "src-1", grain: "file" }),
    );
    expect(log.scrollTop).toBe(parked);
  });
});

const COMPOSER_PLACEHOLDER =
  "メッセージを入力（Enter で送信、Shift+Enter で改行）";

describe("Ctrl+Alt+C", () => {
  async function shortcutHandler() {
    await vi.waitFor(() => {
      if (!listeners.get("chat-shortcut-open")) {
        throw new Error("chat-shortcut-open is not listening");
      }
    });
    const handler = listeners.get("chat-shortcut-open");
    if (!handler) throw new Error("chat-shortcut-open is not listening");
    return handler;
  }

  it("focuses the composer of the conversation already open", async () => {
    await renderChat();
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER);
    box.blur();
    const before = mockInvoke.mock.calls.filter(
      (call) => call[0] === "llm_set_active_thread" || call[0] === "llm_create_thread",
    );
    const handler = await shortcutHandler();
    await act(async () => {
      handler({ payload: { threadId: "thread-a" } });
    });
    await vi.waitFor(() => {
      expect(document.activeElement).toBe(box);
    });
    const after = mockInvoke.mock.calls.filter(
      (call) => call[0] === "llm_set_active_thread" || call[0] === "llm_create_thread",
    );
    expect(after).toEqual(before);
  });

  it("opens another existing conversation and focuses the composer", async () => {
    await renderChat();
    const handler = await shortcutHandler();
    await act(async () => {
      handler({ payload: { threadId: "thread-b" } });
    });
    await screen.findByText("別スレッドの発言");
    await vi.waitFor(() => {
      expect(document.activeElement).toBe(
        screen.getByPlaceholderText(COMPOSER_PLACEHOLDER),
      );
    });
    expect(mockInvoke).toHaveBeenCalledWith("llm_set_active_thread", {
      id: "thread-b",
    });
  });

  it("shows the new empty conversation from the shortcut without creating a second one", async () => {
    const created = {
      id: "thread-new",
      title: "",
      pathPrefix: "",
      noteId: "",
      sortOrder: -1,
      createdAt: 3,
      updatedAt: 3,
    };
    let opened = false;
    const previous = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "llm_list_threads") return opened ? [created] : [];
      if (cmd === "llm_get_active_thread") return opened ? created : null;
      if (cmd === "llm_list_messages" || cmd === "llm_list_sources") return [];
      if (cmd === "llm_create_thread") {
        throw new Error("the shortcut already created the conversation");
      }
      return previous?.(cmd, args);
    });
    render(<Chat />);
    await screen.findByText("会話はまだありません。");
    opened = true;
    const handler = await shortcutHandler();
    await act(async () => {
      handler({ payload: { threadId: created.id } });
    });
    await screen.findByRole("button", { name: "新しい会話" });
    await vi.waitFor(() => {
      expect(document.activeElement).toBe(
        screen.getByPlaceholderText(COMPOSER_PLACEHOLDER),
      );
    });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "llm_create_thread")).toBe(
      false,
    );
  });

  it("starts an empty conversation when the shortcut has no conversation to open", async () => {
    const created = {
      id: "thread-new",
      title: "",
      pathPrefix: "",
      noteId: "",
      sortOrder: -1,
      createdAt: 4,
      updatedAt: 4,
    };
    let threads: Array<typeof created> = [];
    let active: typeof created | null = null;
    const previous = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "llm_list_threads") return threads;
      if (cmd === "llm_get_active_thread") return active;
      if (cmd === "llm_create_thread") {
        threads = [created];
        active = created;
        return created;
      }
      if (cmd === "llm_list_messages" || cmd === "llm_list_sources") return [];
      return previous?.(cmd, args);
    });
    render(<Chat />);
    await screen.findByText("会話はまだありません。");
    const handler = await shortcutHandler();
    await act(async () => {
      handler({ payload: { threadId: "" } });
    });
    await screen.findByRole("button", { name: "新しい会話" });
    expect(mockInvoke).toHaveBeenCalledWith("llm_create_thread", { title: "" });
    await vi.waitFor(() => {
      expect(document.activeElement).toBe(
        screen.getByPlaceholderText(COMPOSER_PLACEHOLDER),
      );
    });
  });

  it("places the caret when the input becomes usable after a reply finishes", async () => {
    const hasFocus = vi.spyOn(document, "hasFocus").mockReturnValue(true);
    try {
      await renderChat();
      fireEvent.click(screen.getByRole("button", { name: "再送" }));
      await screen.findByText("生成中…");
      const during = screen.getByPlaceholderText(
        "追加の指示（次の区切りで反映。Enter で送る）",
      ) as HTMLTextAreaElement;
      expect(during.disabled).toBe(false);
      const handler = await shortcutHandler();
      await act(async () => {
        handler({ payload: { threadId: "thread-a" } });
      });
      expect(document.activeElement).toBe(during);
      await act(async () => {
        releaseSend();
      });
      await vi.waitFor(() => {
        const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER);
        expect((box as HTMLTextAreaElement).disabled).toBe(false);
        expect(document.activeElement).toBe(box);
      });
    } finally {
      hasFocus.mockRestore();
    }
  });

  it("does not pull the caret back after the shortcut focus has landed", async () => {
    const hasFocus = vi.spyOn(document, "hasFocus").mockReturnValue(true);
    try {
      await renderChat();
      const handler = await shortcutHandler();
      await act(async () => {
        handler({ payload: { threadId: "thread-a" } });
      });
      const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER);
      await vi.waitFor(() => expect(document.activeElement).toBe(box));
      const search = screen.getByRole("searchbox");
      await act(async () => {
        search.focus();
      });
      expect(document.activeElement).toBe(search);
      const onFocus = focusHandlers[focusHandlers.length - 1];
      if (!onFocus) throw new Error("focus handler missing");
      await act(async () => {
        onFocus({ payload: true });
      });
      await vi.waitFor(() => {
        expect(document.activeElement).not.toBe(box);
      });
    } finally {
      hasFocus.mockRestore();
    }
  });
});

describe("IME composition Enter", () => {
  it("does not send while IME composition is confirming and still sends on a plain Enter", async () => {
    await renderChat();
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "変換中の文章" } });

    const composing = fireEvent.keyDown(box, {
      key: "Enter",
      isComposing: true,
      keyCode: 229,
    });
    expect(composing).toBe(true);
    expect(sendCalls()).toHaveLength(0);
    expect(box.value).toBe("変換中の文章");

    const processKey = fireEvent.keyDown(box, {
      key: "Enter",
      isComposing: false,
      keyCode: 229,
    });
    expect(processKey).toBe(true);
    expect(sendCalls()).toHaveLength(0);
    expect(box.value).toBe("変換中の文章");

    fireEvent.keyDown(box, { key: "Enter" });
    expect(sendCalls()).toEqual([
      [
        "llm_send",
        { threadId: "thread-a", content: "変換中の文章", webSearch: false, reuse: false },
      ],
    ]);
  });

  it("does not rename a conversation on IME composition Enter", async () => {
    const previous = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "llm_rename_thread") {
        return { ...threadA, title: String(args?.title ?? "") };
      }
      return previous?.(cmd, args);
    });

    await renderChat();
    fireEvent.doubleClick(screen.getByRole("button", { name: "契約の相談" }));
    const input = document.querySelector(".chat-rename");
    if (!(input instanceof HTMLInputElement)) throw new Error("rename field missing");
    fireEvent.change(input, { target: { value: "新しい相談" } });

    const composing = fireEvent.keyDown(input, {
      key: "Enter",
      isComposing: true,
      keyCode: 229,
    });
    expect(composing).toBe(true);
    expect(mockInvoke.mock.calls.some((call) => call[0] === "llm_rename_thread")).toBe(false);
    expect(input.value).toBe("新しい相談");
    expect(document.querySelector(".chat-rename")).toBe(input);

    fireEvent.keyDown(input, { key: "Enter" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(mockInvoke).toHaveBeenCalledWith("llm_rename_thread", {
      id: "thread-a",
      title: "新しい相談",
    });
  });
});

describe("Ctrl+V image paste", () => {
  const pasteTitle = "貼り付け画像（2026-11-12 11時59分01秒）";

  function pastedSource() {
    return {
      id: "paste-1",
      threadId: threadA.id,
      sortOrder: 0,
      origin: "attach",
      path: pasteTitle,
      title: pasteTitle,
      paragraphId: "",
      body: "",
      query: "",
      createdAt: 1,
      grain: "file",
      kind: "image",
      citeNo: 3,
      ocrStatus: "pending",
      storedRelpath: "chat-files/thread-a/paste-1.png",
    };
  }

  it("attaches a clipboard image and leaves typed text alone", async () => {
    pastedAttachResult = {
      thread: threadA,
      sources: [pastedSource()],
      added: 1,
      skipped: 0,
      createdThread: false,
      errors: [],
      remoteOcr: true,
      ocrStarted: false,
      warnings: [],
    };
    await renderChat();
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "この図の続柄は" } });
    const file = new File([Uint8Array.from([137, 80, 78, 71])], "shot.png", {
      type: "image/png",
    });
    const pasted = fireEvent.paste(box, {
      clipboardData: {
        files: [file],
        items: [],
      },
    });
    expect(pasted).toBe(false);
    expect(box.value).toBe("この図の続柄は");
    const chips = await screen.findAllByRole("button", {
      name: /貼り付け画像（2026-11-12 11時59分01秒）/,
    });
    expect(chips.some((button) => button.textContent?.includes(pasteTitle))).toBe(true);
    expect(screen.getByText("画像は設定中の LLM サーバへ送られます")).toBeTruthy();
    const call = mockInvoke.mock.calls.find((entry) => entry[0] === "llm_attach_pasted_image");
    expect(call?.[1]).toEqual(
      expect.objectContaining({
        mime: "image/png",
        threadId: "thread-a",
        dataBase64: btoa(String.fromCharCode(137, 80, 78, 71)),
      }),
    );
  });

  it("pastes plain text without attaching an image", async () => {
    await renderChat();
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER);
    const pasted = fireEvent.paste(box, {
      clipboardData: {
        files: [],
        items: [{ kind: "string", type: "text/plain", getAsFile: () => null }],
        getData: (type: string) => (type === "text/plain" ? "条文を見て" : ""),
      },
    });
    expect(pasted).toBe(true);
    expect(mockInvoke.mock.calls.some((entry) => entry[0] === "llm_attach_pasted_image")).toBe(
      false,
    );
  });

  function screenshot() {
    return new File([Uint8Array.from([137, 80, 78, 71])], "shot.png", {
      type: "image/png",
    });
  }

  it("pastes cell text when the clipboard also holds a picture", async () => {
    await renderChat();
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "下に" } });
    const pasted = fireEvent.paste(box, {
      clipboardData: {
        files: [screenshot()],
        items: [],
        getData: (type: string) => (type === "text/plain" ? "甲の住所" : "<table><td>甲の住所</td></table>"),
      },
    });
    expect(pasted).toBe(true);
    expect(box.value).toBe("下に");
    expect(box.disabled).toBe(false);
    expect(mockInvoke.mock.calls.some((entry) => entry[0] === "llm_attach_pasted_image")).toBe(
      false,
    );
  });

  it("attaches a browser copy-image even when the plain text is the address", async () => {
    pastedAttachResult = {
      thread: threadA,
      sources: [pastedSource()],
      added: 1,
      skipped: 0,
      createdThread: false,
      errors: [],
      remoteOcr: false,
      ocrStarted: false,
      warnings: [],
    };
    await renderChat();
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER);
    const pasted = fireEvent.paste(box, {
      clipboardData: {
        files: [screenshot()],
        items: [],
        getData: (type: string) =>
          type === "text/plain"
            ? "https://example.com/koseki.png"
            : '<img src="https://example.com/koseki.png" alt="戸籍"/>',
      },
    });
    expect(pasted).toBe(false);
    await screen.findAllByRole("button", {
      name: /貼り付け画像（2026-11-12 11時59分01秒）/,
    });
    expect(mockInvoke.mock.calls.some((entry) => entry[0] === "llm_attach_pasted_image")).toBe(
      true,
    );
  });

  it("says to retry a screenshot that arrives during pre-read and leaves the composer open", async () => {
    await renderChat();
    await vi.waitFor(() => {
      if (!listeners.get("llm-ocr-status")) throw new Error("ocr listener missing");
    });
    const onOcr = listeners.get("llm-ocr-status");
    await act(async () => {
      onOcr?.({ payload: { threadId: threadA.id, active: true } });
    });
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER) as HTMLTextAreaElement;
    expect(box.disabled).toBe(false);
    const pasted = fireEvent.paste(box, {
      clipboardData: { files: [screenshot()], items: [], getData: () => "" },
    });
    expect(pasted).toBe(false);
    expect(screen.getByText(PASTE_WHILE_READING)).toBeTruthy();
    expect(mockInvoke.mock.calls.some((entry) => entry[0] === "llm_attach_pasted_image")).toBe(
      false,
    );
    fireEvent.change(box, { target: { value: "終わってから聞く" } });
    expect(box.value).toBe("終わってから聞く");
    expect(box.disabled).toBe(false);
  });

  it("says generation is the reason a screenshot cannot be attached", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    const box = screen.getByPlaceholderText(
      "追加の指示（次の区切りで反映。Enter で送る）",
    ) as HTMLTextAreaElement;
    expect(box.disabled).toBe(false);
    const pasted = fireEvent.paste(box, {
      clipboardData: { files: [screenshot()], items: [], getData: () => "" },
    });
    expect(pasted).toBe(false);
    expect(screen.getByText(PASTE_WHILE_GENERATING)).toBeTruthy();
    expect(screen.queryByText(PASTE_WHILE_READING)).toBeNull();
    expect(mockInvoke.mock.calls.some((entry) => entry[0] === "llm_attach_pasted_image")).toBe(
      false,
    );
    const sends = sendCalls().length;
    fireEvent.change(box, { target: { value: "生成中の下書き" } });
    expect((screen.getByRole("button", { name: "送信" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
    expect(screen.getByRole("button", { name: "停止" })).toBeTruthy();
    fireEvent.keyDown(box, { key: "Enter" });
    expect(box.disabled).toBe(false);
    expect(box.value).toBe("");
    expect(sendCalls()).toHaveLength(sends);
    expect(mockInvoke).toHaveBeenCalledWith("llm_steer", {
      threadId: "thread-a",
      content: "生成中の下書き",
    });
    const bubble = screen.getByText("生成中の下書き").closest("article");
    expect(bubble?.classList.contains("user")).toBe(true);
    expect(bubble?.classList.contains("is-pending")).toBe(true);
    expect(screen.queryByText(/追加の指示/)).toBeNull();
  });

  it("rejects an image over 8MB before calling the backend", async () => {
    await renderChat();
    const box = screen.getByPlaceholderText(COMPOSER_PLACEHOLDER);
    const huge = {
      type: "image/png",
      size: 8 * 1024 * 1024 + 1,
      arrayBuffer: async () => {
        throw new Error("should not read");
      },
    };
    fireEvent.paste(box, {
      clipboardData: { files: [huge], items: [] },
    });
    expect(await screen.findByText("画像が大きすぎます（8 MBまで）。")).toBeTruthy();
    expect(mockInvoke.mock.calls.some((entry) => entry[0] === "llm_attach_pasted_image")).toBe(
      false,
    );
  });
});

describe("index search toggle", () => {
  it("starts on and persists the next state on this thread only", async () => {
    await renderChat();
    const on = screen.getByRole("button", { name: "インデックス検索オン" });
    expect(on.getAttribute("aria-pressed")).toBe("true");
    expect(on.className).toContain("chat-web-toggle");
    expect(on.className).toContain("is-active");
    fireEvent.click(on);
    await screen.findByRole("button", { name: "インデックス検索オフ" });
    expect(mockInvoke).toHaveBeenCalledWith("llm_set_thread_search", {
      id: "thread-a",
      searchEnabled: false,
    });
    const off = screen.getByRole("button", { name: "インデックス検索オフ" });
    expect(off.getAttribute("aria-pressed")).toBe("false");
    expect(off.className).not.toContain("is-active");

    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    await screen.findByText("別スレッドの発言");
    expect(
      screen.getByRole("button", { name: "インデックス検索オン" }).getAttribute("aria-pressed"),
    ).toBe("true");
  });
});

describe("stream batching", () => {
  async function emitNow(text: string, kind = "content") {
    const handler = listeners.get("llm-chat-delta");
    if (!handler) throw new Error("llm-chat-delta is not listening");
    await act(async () => {
      handler({
        payload: { requestId: "req-1", threadId: "thread-a", text, kind },
      });
    });
  }

  async function waitForFlush() {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 90));
    });
  }

  it("shows the first chunk immediately and batches later chunks", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitNow("最初");
    expect(screen.getByText("最初")).toBeTruthy();
    await emitNow("の続き");
    expect(screen.queryByText("最初の続き")).toBeNull();
    expect(screen.getByText("最初")).toBeTruthy();
    await waitForFlush();
    expect(screen.getByText("最初の続き")).toBeTruthy();
  });

  it("keeps thinking and content text exact across the phase change", async () => {
    await renderChat();
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitNow("考え", "reasoning");
    expect(document.querySelector(".chat-thinking-body")?.textContent).toBe("考え");
    await emitNow("中", "reasoning");
    expect(document.querySelector(".chat-thinking-body")?.textContent).toBe("考え");
    await waitForFlush();
    expect(document.querySelector(".chat-thinking-body")?.textContent).toBe("考え中");
    await emitNow("答え");
    expect(screen.getByText("答え")).toBeTruthy();
    await emitNow("です");
    expect(screen.queryByText("答えです")).toBeNull();
    await waitForFlush();
    expect(screen.getByText("答えです")).toBeTruthy();
    fireEvent.click(screen.getByText("処理の過程（思考 1回）"));
    expect(screen.getByText("考え中")).toBeTruthy();
  });

  it("flushes buffered text when generation finishes or the view unmounts", async () => {
    const view = render(<Chat />);
    await screen.findByRole("button", { name: "コピー" });
    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitNow("途中");
    await emitNow("の文");
    expect(screen.queryByText("途中の文")).toBeNull();
    await act(async () => {
      releaseSend();
    });
    await waitFor(() => {
      expect(screen.getByText("完成した回答")).toBeTruthy();
    });
    expect(screen.queryByText("途中の文")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "再送" }));
    await screen.findByText("生成中…");
    await emitNow("残す");
    await emitNow("文字");
    view.unmount();
  });
});
