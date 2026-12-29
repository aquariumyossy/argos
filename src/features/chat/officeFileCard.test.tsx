import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Chat from "./Chat";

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

const editName = "契約書_編集済み（2026-11-12 09-30-00）.docx";
const editReport = [
  `出力ファイル: ${editName}`,
  `[[argos-office]]\tdocx\t${editName}`,
  "元ファイル: 契約書.docx",
  String.raw`保存先: C:\Users\me\AppData\Roaming\Argos\output\${editName}`,
  "残存: あり",
  "「山田太郎」が残っています。",
].join("\n");

type Row = {
  id: string;
  threadId: string;
  role: string;
  content: string;
  createdAt: number;
  kind?: string;
  toolName?: string;
};

let rows: Row[] = [];
let sources: Record<string, unknown>[] = [];
let threads = [thread];
let openError: Error | null = null;

const officePreview = {
  kind: "docx",
  partial: false,
  notice: null,
  blocks: [
    {
      type: "paragraph",
      heading: 0,
      align: "left",
      runs: [{ text: "本文", bold: false, italic: false }],
    },
  ],
  sheets: [],
};

const { mockInvoke, focusHandlers, closeHandlers } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  focusHandlers: [] as Array<(event: { payload: boolean }) => void>,
  closeHandlers: [] as Array<(event: { preventDefault: () => void }) => void>,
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
    onCloseRequested: async (cb: (event: { preventDefault: () => void }) => void) => {
      closeHandlers.push(cb);
      return () => {
        const index = closeHandlers.indexOf(cb);
        if (index >= 0) closeHandlers.splice(index, 1);
      };
    },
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

function row(
  id: string,
  role: string,
  content: string,
  extra: Partial<Row> = {},
): Row {
  return {
    id,
    threadId: thread.id,
    role,
    content,
    createdAt: rows.length + 1,
    ...extra,
  };
}

async function renderChat() {
  render(<Chat />);
}

beforeEach(() => {
  rows = [];
  sources = [];
  threads = [thread];
  openError = null;
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    value: 1024,
  });
  focusHandlers.length = 0;
  closeHandlers.length = 0;
  document.querySelectorAll("[data-preview-drag-overlay]").forEach((node) => node.remove());
  mockInvoke.mockReset();
  mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; threadId?: string; name?: string }) => {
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
      case "llm_delete_thread":
        threads = threads.filter((item) => item.id !== args?.id);
        return null;
      case "llm_set_active_thread":
        return threads.find((item) => item.id === args?.id) ?? threads[0];
      case "llm_list_messages":
        return rows.filter((row) => !args?.threadId || row.threadId === args.threadId);
      case "llm_list_sources":
        return sources;
      case "output_office_layout_preview":
        return officePreview;
      case "llm_context_meter":
        return 10;
      case "consume_chat_shortcut_focus":
        return false;
      case "open_output_file":
        if (openError) throw openError;
        return null;
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
  document.querySelectorAll("[data-preview-drag-overlay]").forEach((node) => node.remove());
});

function pane(): HTMLElement | null {
  const node = document.querySelector("[data-chat-preview-pane]");
  return node instanceof HTMLElement ? node : null;
}

function openButtons() {
  return screen.getAllByRole("button", { name: /を開く$/ });
}

function confirmDeletion() {
  const dialog = screen.getByRole("alertdialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "削除" }));
}

describe("office file cards", () => {
  it("shows one create card per file at the end of the reply and opens it", async () => {
    rows = [
      row("u", "user", "作って"),
      row("call", "assistant", ""),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("n2", "assistant", xlsxNotice, { kind: "notice" }),
      row("reply", "assistant", "できました。"),
    ];
    await renderChat();
    const docx = await screen.findByRole("button", { name: "契約メモ.docx を開く" });
    const xlsx = screen.getByRole("button", { name: "売上集計.xlsx を開く" });
    const reply = screen.getByText("できました。").closest("article");
    expect(reply).toBeTruthy();
    expect(reply?.querySelectorAll("[data-office-card]")).toHaveLength(2);
    expect(reply?.querySelector("[data-office-kind='docx']")).toBeTruthy();
    expect(reply?.querySelector("[data-office-kind='xlsx']")).toBeTruthy();
    expect(
      screen.getByText("できました。").compareDocumentPosition(docx) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      screen
        .getByText("Wordファイルを保存しました（Argos の出力フォルダ）")
        .closest("article")
        ?.querySelector("[data-office-card]"),
    ).toBeNull();
    expect(
      screen
        .getByText("Excelファイルを保存しました（Argos の出力フォルダ）")
        .closest("article")
        ?.querySelector("[data-office-card]"),
    ).toBeNull();
    expect(document.querySelector(".chat-cite-badge")).toBeNull();
    expect(screen.queryByRole("button", { name: "フォルダを開く" })).toBeNull();
    expect(openButtons()).toHaveLength(2);
    expect(docx.textContent).toBe("開く");
    expect(xlsx.textContent).toBe("開く");

    fireEvent.click(docx);
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", {
      name: "契約メモ.docx",
    });
    fireEvent.click(xlsx);
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", {
      name: "売上集計.xlsx",
    });
  });

  it("shows an edit card with the original name and opens the new file", async () => {
    rows = [
      row("u", "user", "直して"),
      row("call", "assistant", "編集します。"),
      row("tool", "tool", editReport, { toolName: "edit_office" }),
      row("reply", "assistant", "編集しました。"),
    ];
    await renderChat();
    const open = await screen.findByRole("button", { name: `${editName} を開く` });
    const reply = screen.getByText("編集しました。").closest("article");
    expect(reply?.contains(open)).toBe(true);
    expect(reply?.querySelectorAll("[data-office-card]")).toHaveLength(1);
    expect(reply?.querySelector("[data-office-kind='docx']")).toBeTruthy();
    expect(screen.getByText("元：契約書.docx").closest("article")).toBe(reply);
    expect(
      screen.getByText("編集しました。").compareDocumentPosition(open) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    const leftovers = screen.getAllByText("「山田太郎」が残っています。");
    expect(leftovers.length).toBeGreaterThan(0);
    expect(leftovers.every((node) => node.closest("article") !== reply)).toBe(true);
    expect(document.querySelector(".chat-cite-badge")).toBeNull();
    expect(screen.queryByRole("button", { name: "フォルダを開く" })).toBeNull();
    expect(open.textContent).toBe("開く");

    fireEvent.click(open);
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", { name: editName });
    expect(mockInvoke).not.toHaveBeenCalledWith("open_output_file", {
      name: "契約書.docx",
    });
  });

  it("keeps a card on the announcing row when there is no later reply", async () => {
    rows = [
      row("u", "user", "作って"),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("tool", "tool", editReport, { toolName: "edit_office" }),
    ];
    await renderChat();
    const created = await screen.findByRole("button", { name: "契約メモ.docx を開く" });
    const edited = screen.getByRole("button", { name: `${editName} を開く` });
    expect(openButtons()).toHaveLength(2);
    expect(document.querySelectorAll("[data-office-card]")).toHaveLength(2);
    expect(document.querySelector(".chat-cite-badge")).toBeNull();
    expect(screen.getByText("元：契約書.docx")).toBeTruthy();
    expect(
      screen
        .getByText("Wordファイルを保存しました（Argos の出力フォルダ）")
        .closest("article")
        ?.contains(created),
    ).toBe(true);

    fireEvent.click(edited);
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", { name: editName });
  });


  it("opens an HTML file in the right pane and keeps 開く on the OS app", async () => {
    const edited = "手数料_編集済み（2026-11-13 02-50-00）.html";
    const htmlNotice = [
      "HTMLファイルを保存しました（Argos の出力フォルダ）",
      "[[argos-office]]\thtml\t手数料.html",
    ].join("\n");
    const editReport = [
      `出力ファイル: ${edited}`,
      `[[argos-office]]\thtml\t${edited}`,
      "元ファイル: 手数料.html",
    ].join("\n");
    rows = [
      row("u", "user", "計算して"),
      row("n1", "assistant", htmlNotice, { kind: "notice" }),
      row("tool", "tool", editReport, { toolName: "edit_html" }),
      row("reply", "assistant", "できました。"),
    ];
    await renderChat();
    const open = await screen.findByRole("button", { name: "手数料.html を開く" });
    const openEdited = screen.getByRole("button", { name: `${edited} を開く` });
    const reply = screen.getByText("できました。").closest("article");
    expect(reply?.querySelectorAll("[data-office-card]")).toHaveLength(2);
    expect(reply?.querySelector("[data-office-kind='html']")).toBeTruthy();
    expect(screen.getByText("元：手数料.html").closest("article")).toBe(reply);
    expect(reply?.querySelector("iframe")).toBeNull();
    expect(screen.queryByRole("button", { name: "大きく表示" })).toBeNull();
    expect(pane()).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "手数料.html をプレビュー" }));
    const frame = pane()?.querySelector("iframe");
    expect(frame).toBeTruthy();
    expect(frame?.getAttribute("sandbox")).toBeNull();
    expect(frame?.getAttribute("referrerpolicy")).toBe("no-referrer");
    expect(frame?.getAttribute("src")).toContain("shell?name=%E6%89%8B%E6%95%B0%E6%96%99.html");
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("手数料.html");
    expect(mockInvoke).not.toHaveBeenCalledWith("show_html_preview", expect.anything());
    expect(mockInvoke).not.toHaveBeenCalledWith("output_office_layout_preview", expect.anything());

    fireEvent.click(open);
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", { name: "手数料.html" });
    fireEvent.click(screen.getByRole("button", { name: `${edited} をプレビュー` }));
    expect(pane()?.querySelector("iframe")?.getAttribute("src")).toContain(
      encodeURIComponent(edited),
    );
    fireEvent.click(openEdited);
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", { name: edited });
  });

  it("previews Word from the output folder by file name and leaves 開く on the OS app", async () => {
    rows = [
      row("u", "user", "作って"),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("reply", "assistant", "できました。"),
    ];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1400 });
    await renderChat();
    await screen.findByRole("button", { name: "契約メモ.docx を開く" });
    expect(pane()).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "契約メモ.docx をプレビュー" }));
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("契約メモ.docx");
    expect(await screen.findByText("本文")).toBeTruthy();
    expect(mockInvoke).toHaveBeenCalledWith("output_office_layout_preview", {
      name: "契約メモ.docx",
    });
    expect(mockInvoke).not.toHaveBeenCalledWith("office_layout_preview", expect.anything());
    const previewCall = mockInvoke.mock.calls.find(
      (args) => args[0] === "output_office_layout_preview",
    );
    expect(previewCall?.[1]).toEqual({ name: "契約メモ.docx" });

    fireEvent.click(screen.getByRole("button", { name: "契約メモ.docx を開く" }));
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", { name: "契約メモ.docx" });
    fireEvent.click(pane()!.querySelector(".chat-preview-open")!);
    expect(mockInvoke).toHaveBeenCalledWith("open_output_file", { name: "契約メモ.docx" });
  });

  it("does not auto-open on a narrow window, and a manual open collapses the conversation list", async () => {
    rows = [
      row("u", "user", "作って"),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("reply", "assistant", "できました。"),
    ];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 900 });
    await renderChat();
    await screen.findByRole("button", { name: "契約メモ.docx を開く" });
    expect(pane()).toBeNull();
    expect(document.querySelector(".chat")?.classList.contains("chat--sidebar-collapsed")).toBe(
      false,
    );

    fireEvent.click(screen.getByRole("button", { name: "契約メモ.docx をプレビュー" }));
    expect(pane()).toBeTruthy();
    expect(document.querySelector(".chat")?.classList.contains("chat--sidebar-collapsed")).toBe(
      true,
    );
    expect(document.querySelector(".chat")?.getAttribute("style")).toContain("0px 0px");
  });

  it("auto-opens a newly generated file only when the chat window is wide enough", async () => {
    rows = [
      row("u", "user", "作って"),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("reply", "assistant", "できました。"),
    ];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1280 });
    await renderChat();
    await screen.findByRole("button", { name: "契約メモ.docx を開く" });
    expect(pane()).toBeNull();

    rows = [
      ...rows,
      row("n2", "assistant", xlsxNotice, { kind: "notice" }),
    ];
    expect(focusHandlers.length).toBeGreaterThan(0);
    await act(async () => {
      focusHandlers[0]!({ payload: true });
    });
    await waitFor(() => {
      expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("売上集計.xlsx");
    });

    cleanup();
    rows = [
      row("u", "user", "作って"),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("reply", "assistant", "できました。"),
    ];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 900 });
    render(<Chat />);
    await screen.findByRole("button", { name: "契約メモ.docx を開く" });
    rows = [...rows, row("n2", "assistant", xlsxNotice, { kind: "notice" })];
    await act(async () => {
      focusHandlers[0]!({ payload: true });
    });
    await screen.findByRole("button", { name: "売上集計.xlsx をプレビュー" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(pane()).toBeNull();
  });

  it("closes the right pane when the conversation changes", async () => {
    const other = { ...thread, id: "thread-b", title: "別の会話" };
    threads = [thread, other];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1400 });
    rows = [
      row("u", "user", "作って"),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("reply", "assistant", "できました。"),
    ];
    await renderChat();
    fireEvent.click(await screen.findByRole("button", { name: "契約メモ.docx をプレビュー" }));
    expect(pane()).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "別の会話" }));
    expect(await screen.findByRole("button", { name: "別の会話" })).toBeTruthy();
    expect(pane()).toBeNull();
    expect(mockInvoke).toHaveBeenCalledWith("llm_set_active_thread", { id: "thread-b" });
  });

  it("closes the right pane when the active thread changes without selecting it", async () => {
    const other = { ...thread, id: "thread-b", title: "別の会話" };
    threads = [thread, other];
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1400 });
    rows = [
      row("u", "user", "作って"),
      row("n1", "assistant", docxNotice, { kind: "notice" }),
      row("reply", "assistant", "できました。"),
    ];
    await renderChat();
    fireEvent.click(await screen.findByRole("button", { name: "契約メモ.docx をプレビュー" }));
    expect(pane()).toBeTruthy();

    const otherRow = document.querySelector('[data-thread-id="thread-b"]');
    fireEvent.click(otherRow!.querySelector('[aria-label="会話を削除"]')!);
    confirmDeletion();
    await act(async () => {
      await Promise.resolve();
    });
    expect(pane()).toBeTruthy();

    const currentRow = document.querySelector('[data-thread-id="thread-a"]');
    fireEvent.click(currentRow!.querySelector('[aria-label="会話を削除"]')!);
    confirmDeletion();
    await waitFor(() => expect(pane()).toBeNull());
  });

  it("opens an outlook citation with open_hit and does not ask for a file path", async () => {
    rows = [row("u", "user", "メールは"), row("reply", "assistant", "これです [1]")];
    sources = [
      {
        id: "mail-1",
        threadId: thread.id,
        sortOrder: 0,
        origin: "tool",
        path: "outlook:store/entry",
        title: "受信メール",
        paragraphId: "outlook:store/entry#1",
        body: "本文",
        query: "メール",
        createdAt: 1,
        kind: "email",
        citedAssistantMessageId: "reply",
        citeNo: 1,
      },
    ];
    await renderChat();
    fireEvent.click(await screen.findByRole("button", { name: "[1] 受信メール" }));
    await waitFor(() => {
      expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("受信メール");
    });
    fireEvent.click(await screen.findByRole("button", { name: "Outlookで開く" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("open_hit", { path: "outlook:store/entry" });
    });
    expect(pane()?.querySelector(".chat-preview-open")).toBeNull();
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "llm_attached_file_path",
      expect.anything(),
    );
  });

  it("opens a citation in the right pane and leaves notes and web links outside it", async () => {
    rows = [
      row("u", "user", "調べて"),
      row("reply", "assistant", "回答です [1]"),
    ];
    sources = [
      {
        id: "s1",
        threadId: thread.id,
        sortOrder: 0,
        origin: "tool",
        path: "C:/docs/契約書.txt",
        title: "契約書",
        paragraphId: "p1",
        body: "抜粋本文",
        query: "契約",
        createdAt: 1,
        citedAssistantMessageId: "reply",
        citeNo: 1,
      },
    ];
    await renderChat();
    fireEvent.click(await screen.findByRole("button", { name: "[1] 契約書" }));
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("契約書");
    expect(mockInvoke).not.toHaveBeenCalledWith("show_preview_window", expect.anything());
    fireEvent.click(pane()!.querySelector(".chat-preview-close")!);
    expect(pane()).toBeNull();

    const cite = document.querySelector("button.md-cite");
    expect(cite).toBeTruthy();
    fireEvent.click(cite!);
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("契約書");
  });

  it("keeps a note link and a web link out of the right pane", async () => {
    rows = [row("u", "user", "調べて"), row("reply", "assistant", "回答です [1]")];
    sources = [
      {
        id: "note",
        threadId: thread.id,
        sortOrder: 0,
        origin: "tool",
        path: "note:note-1",
        title: "相談メモ",
        paragraphId: "",
        body: "",
        query: "",
        createdAt: 1,
        kind: "note",
        citedAssistantMessageId: "reply",
        citeNo: 1,
      },
    ];
    await renderChat();
    fireEvent.click(await screen.findByRole("button", { name: "[1] 相談メモ" }));
    expect(pane()).toBeNull();
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("set_active_note", { id: "note-1" });
      expect(mockInvoke).toHaveBeenCalledWith("show_notes_window");
    });

    cleanup();
    sources = [
      {
        id: "web",
        threadId: thread.id,
        sortOrder: 0,
        origin: "tool",
        path: "https://example.com/a",
        title: "参考サイト",
        paragraphId: "",
        body: "",
        query: "",
        createdAt: 1,
        kind: "web",
        citedAssistantMessageId: "reply",
        citeNo: 1,
      },
    ];
    render(<Chat />);
    fireEvent.click(await screen.findByRole("button", { name: "[1] 参考サイト" }));
    expect(pane()).toBeNull();
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("open_web_url", { url: "https://example.com/a" });
    });
  });

  it("opens the composer preview button in the pane and leaves the chip body as the grain toggle", async () => {
    sources = [
      {
        id: "s1",
        threadId: thread.id,
        sortOrder: 0,
        origin: "attach",
        path: "C:/docs/契約書.txt",
        title: "契約書",
        paragraphId: "p1",
        body: "段落",
        query: "",
        createdAt: 1,
      },
    ];
    await renderChat();
    const preview = await screen.findByRole("button", { name: "プレビュー" });
    fireEvent.click(screen.getByRole("button", { name: "契約書" }));
    expect(pane()).toBeNull();
    expect(mockInvoke).toHaveBeenCalledWith("llm_preview_source_file", { id: "s1" });
    expect(mockInvoke).not.toHaveBeenCalledWith("show_preview_window", expect.anything());

    fireEvent.click(preview);
    expect(pane()?.querySelector(".chat-preview-title")?.textContent).toBe("契約書");
    expect(mockInvoke).not.toHaveBeenCalledWith("show_preview_window", expect.anything());
  });
});
