import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Routines from "./Routines";
import { answerConfirm } from "../../components/confirmDialogTestHelpers";

const { mockInvoke, listeners, mockWriteText, windowState } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, (event?: { payload?: unknown }) => void>(),
  mockWriteText: vi.fn(),
  windowState: {
    visible: true,
    focusHandlers: [] as Array<(event: { payload: boolean }) => void>,
  },
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: () => void) => {
    listeners.set(name, cb);
    return () => {
      if (listeners.get(name) === cb) listeners.delete(name);
    };
  },
}));

vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  writeText: (...args: unknown[]) => mockWriteText(...args),
}));

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isVisible: async () => windowState.visible,
    onFocusChanged: async (cb: (event: { payload: boolean }) => void) => {
      windowState.focusHandlers.push(cb);
      return () => {
        windowState.focusHandlers = windowState.focusHandlers.filter((handler) => handler !== cb);
      };
    },
  }),
}));

const routine = {
  id: "r1",
  name: "毎朝のメール確認",
  prompt: "新着メールをまとめて",
  enabled: true,
  scheduleKind: "daily",
  scheduleJson: '{"kind":"daily","time":"08:00"}',
  pathPrefix: "",
  pendingMode: "always",
  nextRunAt: 1,
  lastRunAt: 0,
};

const pendingRun = {
  id: "run1",
  routineId: "r1",
  startedAt: 1_700_000_000,
  finishedAt: 1_700_000_010,
  status: "ok",
  result: "新着が1件あります。",
  error: "",
  pending: true,
  readAt: 0,
  trigger: "schedule",
};

let pendingCount = 1;
let runs = [pendingRun];
let runningId: string | null = null;

beforeEach(() => {
  pendingCount = 1;
  runs = [{ ...pendingRun }];
  runningId = null;
  windowState.visible = true;
  windowState.focusHandlers = [];
  listeners.clear();
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => (windowState.visible ? "visible" : "hidden"),
  });
  mockInvoke.mockReset();
  mockWriteText.mockReset();
  mockWriteText.mockResolvedValue(undefined);
  mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string }) => {
    switch (cmd) {
      case "get_settings":
        return { fontSize: 14 };
      case "routine_list":
        return [routine];
      case "list_folders":
        return [];
      case "routine_pending_count":
        return pendingCount;
      case "routine_pending_runs":
        return pendingCount
          ? [{ id: "run1", routineId: "r1", routineName: routine.name, startedAt: 1, pending: true }]
          : [];
      case "routine_running_progress":
        return runningId ? { routineId: runningId, step: "索引を検索しています" } : null;
      case "routine_list_runs":
        return runs.map((row) => ({ ...row }));
      case "routine_open_run": {
        pendingCount = 0;
        const current = runs.find((row) => row.id === args?.id) ?? runs[0] ?? pendingRun;
        const opened = { ...current, pending: false, readAt: 1 };
        runs = runs.map((row) => (row.id === opened.id ? opened : row));
        return opened;
      }
      case "routine_set_enabled":
        return { ...routine, enabled: false };
      case "routine_run_now":
        runningId = "r1";
        return null;
      case "routine_take_focus":
        return null;
      case "routine_running_id":
        return runningId;
      case "routine_cancel_running":
        runningId = null;
        return true;
      default:
        return null;
    }
  });
});

afterEach(() => {
  cleanup();
});

describe("行動予定", () => {
  it("lists a routine, shows history, and marks a result read", async () => {
    render(<Routines />);
    expect(await screen.findByRole("heading", { name: "毎朝のメール確認" })).toBeTruthy();
    expect(screen.getByText("毎日 08:00 ・ オン")).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: /完了/ }));
    expect(await screen.findByText("新着が1件あります。")).toBeTruthy();
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("routine_open_run", { id: "run1" });
    });
  });

  it("renders a Markdown result and copies the displayed text", async () => {
    runs = [
      {
        ...pendingRun,
        result: "# 見出し\n\n**強調** と [外部](https://example.com/a)\n\n- 項目\n",
      },
    ];
    render(<Routines />);
    fireEvent.click(await screen.findByRole("button", { name: /完了/ }));
    expect(await screen.findByRole("heading", { name: "見出し" })).toBeTruthy();
    expect(screen.getByText("強調")).toBeTruthy();
    const link = screen.getByRole("link", { name: "外部" });
    expect(link.getAttribute("href")).toBe("https://example.com/a");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toContain("noreferrer");
    fireEvent.click(screen.getByRole("button", { name: "コピー" }));
    await waitFor(() => {
      expect(mockWriteText).toHaveBeenCalledWith(
        "# 見出し\n\n**強調** と [外部](https://example.com/a)\n\n- 項目\n",
      );
    });
    expect(await screen.findByText("コピーしました")).toBeTruthy();
  });

  it("shows an error-only result in a plain block and copies the error", async () => {
    runs = [
      {
        ...pendingRun,
        status: "error",
        result: "接続に失敗しました\nstack line",
        error: "接続に失敗しました\nstack line",
      },
    ];
    render(<Routines />);
    fireEvent.click(await screen.findByRole("button", { name: /失敗/ }));
    const block = await screen.findByText(/接続に失敗しました/);
    expect(block.closest("pre")?.className).toContain("routines-result-error");
    expect(block.closest("pre")?.textContent).toBe("接続に失敗しました\nstack line");
    expect(block.closest(".routines-result-md")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "コピー" }));
    await waitFor(() => {
      expect(mockWriteText).toHaveBeenCalledWith("接続に失敗しました\nstack line");
    });
  });

  it("keeps （本文なし） when both result and error are empty", async () => {
    runs = [{ ...pendingRun, result: "", error: "" }];
    render(<Routines />);
    fireEvent.click(await screen.findByRole("button", { name: /完了/ }));
    expect(await screen.findByText("（本文なし）")).toBeTruthy();
    const copy = screen.getByRole("button", { name: "コピー" });
    expect(copy).toHaveProperty("disabled", true);
    fireEvent.click(copy);
    expect(mockWriteText).not.toHaveBeenCalled();
  });

  it("keeps Markdown heading hierarchy inside the result pane", async () => {
    runs = [
      {
        ...pendingRun,
        result: "## 結果の見出し\n\n本文です。\n",
      },
    ];
    render(<Routines />);
    fireEvent.click(await screen.findByRole("button", { name: /完了/ }));
    const heading = await screen.findByRole("heading", { name: "結果の見出し" });
    expect(heading.closest(".md-body")).toBeTruthy();
    expect(heading.closest(".routines-result-head")).toBeNull();
  });

  it("can create from the empty form and trigger 今すぐ実行", async () => {
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "今すぐ実行" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("routine_run_now", { id: "r1" });
    });
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    expect(screen.getByText("行動予定を作成")).toBeTruthy();
    expect(screen.getByText("毎回確認待ちにする")).toBeTruthy();
    expect(screen.getByText("変化・該当があるときだけ確認待ちにする")).toBeTruthy();
    expect(screen.getByRole("checkbox", { name: "この行動予定をオンにする" })).toBeTruthy();
  });

  it("opens the other windows from icon navigation", async () => {
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    expect(screen.queryByRole("button", { name: "チャット" })?.textContent).toBe("");
    fireEvent.click(screen.getByRole("button", { name: "検索" }));
    fireEvent.click(screen.getByRole("button", { name: "チャット" }));
    fireEvent.click(screen.getByRole("button", { name: "ノート" }));
    fireEvent.click(screen.getByRole("button", { name: "設定" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("show_popup_window");
      expect(mockInvoke).toHaveBeenCalledWith("show_chat_window");
      expect(mockInvoke).toHaveBeenCalledWith("show_notes_window");
      expect(mockInvoke).toHaveBeenCalledWith("show_settings_window");
    });
  });

  it("keeps a new-routine draft when another routine updates", async () => {
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    const name = screen.getByPlaceholderText("毎朝のメール確認");
    const prompt = screen.getByPlaceholderText("新着メールをまとめて");
    fireEvent.change(name, { target: { value: "作成中の予定" } });
    fireEvent.change(prompt, { target: { value: "書きかけの指示" } });

    listeners.get("routines-updated")?.();
    await waitFor(() => {
      expect(mockInvoke.mock.calls.filter((call) => call[0] === "routine_list").length).toBeGreaterThan(1);
    });

    expect(screen.getByText("行動予定を作成")).toBeTruthy();
    expect((screen.getByPlaceholderText("毎朝のメール確認") as HTMLInputElement).value).toBe(
      "作成中の予定",
    );
    expect((screen.getByPlaceholderText("新着メールをまとめて") as HTMLTextAreaElement).value).toBe(
      "書きかけの指示",
    );
  });

  it("leaves edit mode and shows the focused run from chat", async () => {
    let focus: { routineId: string; runId: string } | null = null;
    mockInvoke.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return [routine];
        case "list_folders":
          return [];
        case "routine_pending_count":
          return pendingCount;
        case "routine_pending_runs":
          return [];
        case "routine_running_progress":
          return null;
        case "routine_list_runs":
          return runs.map((row) => ({ ...row }));
        case "routine_take_focus": {
          const next = focus;
          focus = null;
          return next;
        }
        case "routine_open_run": {
          pendingCount = 0;
          const opened = { ...(runs[0] ?? pendingRun), pending: false, readAt: 1 };
          runs = [opened];
          return opened;
        }
        case "routine_running_id":
          return runningId;
        default:
          return null;
      }
    });
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    expect(await screen.findByText("行動予定を編集")).toBeTruthy();
    focus = { routineId: "r1", runId: "run1" };
    listeners.get("routines-focus")?.();
    expect(await screen.findByText("新着が1件あります。")).toBeTruthy();
    expect(screen.queryByText("行動予定を編集")).toBeNull();
  });

  it("keeps header actions in the heading row", async () => {
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    const header = document.querySelector(".routines-main-head");
    const actions = header?.querySelector(".routines-actions");
    expect(header?.querySelector(".routines-main-head-text")).toBeTruthy();
    expect(actions).toBeTruthy();
    for (const name of ["オフにする", "今すぐ実行", "編集", "削除"]) {
      const button = screen.getByRole("button", { name });
      expect(actions?.contains(button)).toBe(true);
    }
  });

  it("shows 停止 while a routine is running and sends the stop command", async () => {
    runningId = "r1";
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    expect(await screen.findByText(/索引を検索しています/)).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: "停止" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("routine_cancel_running");
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "停止" })).toBeNull();
    });
  });

  it("opens the latest unread result when a routine is selected", async () => {
    render(<Routines />);
    expect(await screen.findByText("新着が1件あります。")).toBeTruthy();
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("routine_open_run", { id: "run1" });
    });
  });

  it("does not mark unread results read while the window is hidden", async () => {
    windowState.visible = false;
    render(<Routines />);
    expect(await screen.findByRole("heading", { name: "毎朝のメール確認" })).toBeTruthy();
    await waitFor(() => {
      expect(mockInvoke.mock.calls.some((call) => call[0] === "routine_list_runs")).toBe(true);
    });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "routine_open_run")).toBe(false);
    expect(screen.getByLabelText("未読 1")).toBeTruthy();
    expect(pendingCount).toBe(1);
  });

  it("opens a newer unread result when the selected row is clicked again", async () => {
    render(<Routines />);
    expect(await screen.findByText("新着が1件あります。")).toBeTruthy();
    runs = [
      {
        ...pendingRun,
        id: "run2",
        startedAt: pendingRun.startedAt + 60,
        result: "新しい未読結果です。",
        pending: true,
      },
      { ...pendingRun, pending: false, readAt: 1 },
    ];
    pendingCount = 1;
    fireEvent.click(screen.getByRole("button", { name: /毎朝のメール確認/ }));
    expect(await screen.findByText("新しい未読結果です。")).toBeTruthy();
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("routine_open_run", { id: "run2" });
    });
  });

  it("refreshes an opened running result after it completes", async () => {
    runs = [
      {
        ...pendingRun,
        status: "running",
        result: "",
        pending: false,
        finishedAt: 0,
      },
    ];
    pendingCount = 0;
    runningId = "r1";
    render(<Routines />);
    expect(await screen.findByText("（本文なし）")).toBeTruthy();
    runs = [
      {
        ...pendingRun,
        status: "ok",
        result: "実行が終わりました。",
        pending: true,
      },
    ];
    pendingCount = 1;
    runningId = null;
    listeners.get("routines-updated")?.();
    expect(await screen.findByText("実行が終わりました。")).toBeTruthy();
    await waitFor(() => {
      expect(document.querySelector(".routines-runs .routines-badge")).toBeNull();
    });
  });

  it("keeps an already open historical run after the window loses and regains focus", async () => {
    pendingCount = 0;
    runs = [{ ...pendingRun, pending: false, readAt: 1, result: "以前の結果です。" }];
    render(<Routines />);
    expect(await screen.findByText("以前の結果です。")).toBeTruthy();
    runs = [
      {
        ...pendingRun,
        id: "run2",
        startedAt: pendingRun.startedAt + 60,
        result: "新しい未読結果です。",
        pending: true,
      },
      { ...pendingRun, pending: false, readAt: 1, result: "以前の結果です。" },
    ];
    pendingCount = 1;
    await act(async () => {
      for (const handler of windowState.focusHandlers) handler({ payload: false });
    });
    windowState.visible = true;
    await act(async () => {
      for (const handler of windowState.focusHandlers) handler({ payload: true });
    });
    expect(screen.getByText("以前の結果です。")).toBeTruthy();
    expect(screen.queryByText("新しい未読結果です。")).toBeNull();
    expect(
      mockInvoke.mock.calls.some(
        (call) => call[0] === "routine_open_run" && (call[1] as { id?: string })?.id === "run2",
      ),
    ).toBe(false);
    expect(pendingCount).toBe(1);
  });

  it("keeps an explicit focus target when the window becomes visible", async () => {
    const oldRun = {
      ...pendingRun,
      id: "old",
      startedAt: pendingRun.startedAt - 60,
      result: "以前の未読結果です。",
      pending: true,
    };
    const newRun = {
      ...pendingRun,
      id: "new",
      result: "新しい未読結果です。",
      pending: true,
    };
    runs = [newRun, oldRun];
    pendingCount = 2;
    windowState.visible = false;
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string }) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return [routine];
        case "list_folders":
          return [];
        case "routine_pending_count":
          return pendingCount;
        case "routine_pending_runs":
          return runs
            .filter((row) => row.pending)
            .map((row) => ({
              id: row.id,
              routineId: row.routineId,
              routineName: routine.name,
              startedAt: row.startedAt,
              pending: true,
            }));
        case "routine_running_progress":
          return null;
        case "routine_list_runs":
          return runs.map((row) => ({ ...row }));
        case "routine_open_run": {
          const current = runs.find((row) => row.id === args?.id) ?? runs[0] ?? pendingRun;
          const opened = { ...current, pending: false, readAt: 1 };
          runs = runs.map((row) => (row.id === opened.id ? opened : row));
          pendingCount = runs.filter((row) => row.pending).length;
          return opened;
        }
        case "routine_take_focus":
          return { routineId: "r1", runId: "old" };
        case "routine_running_id":
          return runningId;
        default:
          return null;
      }
    });
    render(<Routines />);
    expect(await screen.findByText("以前の未読結果です。")).toBeTruthy();
    windowState.visible = true;
    await act(async () => {
      for (const handler of windowState.focusHandlers) handler({ payload: true });
    });
    expect(screen.getByText("以前の未読結果です。")).toBeTruthy();
    expect(screen.queryByText("新しい未読結果です。")).toBeNull();
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "routine_open_run")).toEqual([
      ["routine_open_run", { id: "old" }],
    ]);
  });

  it("opens only the requested run when focus IPC is still pending as the window appears", async () => {
    const other = { ...routine, id: "r2", name: "夕方の確認" };
    const runA = {
      ...pendingRun,
      id: "a-new",
      routineId: "r1",
      result: "予定Aの新しい未読です。",
      pending: true,
    };
    const runBOld = {
      ...pendingRun,
      id: "b-old",
      routineId: "r2",
      startedAt: pendingRun.startedAt - 60,
      result: "予定Bの以前の未読です。",
      pending: true,
    };
    const runBNew = {
      ...pendingRun,
      id: "b-new",
      routineId: "r2",
      result: "予定Bの新しい未読です。",
      pending: true,
    };
    let runsA = [runA];
    let runsB = [runBNew, runBOld];
    pendingCount = 3;
    windowState.visible = false;
    let takeFocusCalls = 0;
    let releaseTakeFocus: (value: { routineId: string; runId: string } | null) => void = () => {};
    let releaseOpenRun: () => void = () => {};
    const takeFocusPending = new Promise<{ routineId: string; runId: string } | null>((resolve) => {
      releaseTakeFocus = resolve;
    });
    const openRunPending = new Promise<void>((resolve) => {
      releaseOpenRun = resolve;
    });
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; routineId?: string }) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return [routine, other];
        case "list_folders":
          return [];
        case "routine_pending_count":
          return pendingCount;
        case "routine_pending_runs":
          return [...runsA, ...runsB]
            .filter((row) => row.pending)
            .map((row) => ({
              id: row.id,
              routineId: row.routineId,
              routineName: row.routineId === "r2" ? other.name : routine.name,
              startedAt: row.startedAt,
              pending: true,
            }));
        case "routine_running_progress":
          return null;
        case "routine_list_runs":
          return (args?.routineId === "r2" ? runsB : runsA).map((row) => ({ ...row }));
        case "routine_open_run": {
          if (args?.id === "b-old") await openRunPending;
          const source = args?.id === "b-old" || args?.id === "b-new" ? runsB : runsA;
          const current = source.find((row) => row.id === args?.id) ?? source[0] ?? runA;
          const opened = { ...current, pending: false, readAt: 1 };
          if (opened.routineId === "r2") {
            runsB = runsB.map((row) => (row.id === opened.id ? opened : row));
          } else {
            runsA = runsA.map((row) => (row.id === opened.id ? opened : row));
          }
          pendingCount = [...runsA, ...runsB].filter((row) => row.pending).length;
          return opened;
        }
        case "routine_take_focus":
          takeFocusCalls += 1;
          if (takeFocusCalls === 1) return null;
          return takeFocusPending;
        case "routine_running_id":
          return runningId;
        default:
          return null;
      }
    });
    render(<Routines />);
    expect(await screen.findByRole("heading", { name: "毎朝のメール確認" })).toBeTruthy();
    expect(mockInvoke.mock.calls.some((call) => call[0] === "routine_open_run")).toBe(false);

    listeners.get("routines-focus")?.();
    await waitFor(() => {
      expect(takeFocusCalls).toBeGreaterThan(1);
    });
    windowState.visible = true;
    await act(async () => {
      for (const handler of windowState.focusHandlers) handler({ payload: true });
    });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "routine_open_run")).toBe(false);

    releaseTakeFocus({ routineId: "r2", runId: "b-old" });
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("routine_open_run", { id: "b-old" });
    });
    expect(screen.queryByText("予定Aの新しい未読です。")).toBeNull();
    expect(screen.queryByText("予定Bの新しい未読です。")).toBeNull();

    releaseOpenRun();
    expect(await screen.findByText("予定Bの以前の未読です。")).toBeTruthy();
    expect(screen.queryByText("予定Aの新しい未読です。")).toBeNull();
    expect(screen.queryByText("予定Bの新しい未読です。")).toBeNull();
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "routine_open_run")).toEqual([
      ["routine_open_run", { id: "b-old" }],
    ]);
    expect(runsA[0]?.pending).toBe(true);
    expect(runsB.find((row) => row.id === "b-new")?.pending).toBe(true);
    expect(runsB.find((row) => row.id === "b-old")?.pending).toBe(false);
  });

  it("shows 全文を表示 after the instruction box is measured again", async () => {
    const original = routine.prompt;
    routine.prompt = "毎朝のメールを確認して、期限が近いものをまとめてください。".repeat(4);
    const observers: Array<() => void> = [];
    class FakeResizeObserver {
      callback: () => void;
      constructor(callback: () => void) {
        this.callback = callback;
      }
      observe() {
        observers.push(this.callback);
      }
      disconnect() {}
      unobserve() {}
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    try {
      render(<Routines />);
      const prompt = await screen.findByText(routine.prompt);
      Object.defineProperty(prompt, "scrollHeight", { configurable: true, value: 96 });
      Object.defineProperty(prompt, "clientHeight", { configurable: true, value: 32 });
      observers.forEach((notify) => notify());
      expect(await screen.findByRole("button", { name: "全文を表示" })).toBeTruthy();
    } finally {
      routine.prompt = original;
      vi.unstubAllGlobals();
    }
  });

  it("restores 全文を表示 after leaving edit mode", async () => {
    const original = routine.prompt;
    routine.prompt = "毎朝のメールを確認して、期限が近いものをまとめてください。".repeat(4);
    const observers: Array<() => void> = [];
    class FakeResizeObserver {
      callback: () => void;
      constructor(callback: () => void) {
        this.callback = callback;
      }
      observe() {
        observers.push(this.callback);
      }
      disconnect() {}
      unobserve() {}
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    const measure = () => {
      const prompt = screen.getByText(routine.prompt);
      Object.defineProperty(prompt, "scrollHeight", { configurable: true, value: 96 });
      Object.defineProperty(prompt, "clientHeight", { configurable: true, value: 32 });
      observers.forEach((notify) => notify());
    };
    try {
      render(<Routines />);
      await screen.findByText(routine.prompt);
      measure();
      expect(await screen.findByRole("button", { name: "全文を表示" })).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "編集" }));
      expect(await screen.findByText("行動予定を編集")).toBeTruthy();
      fireEvent.click(screen.getByRole("button", { name: "キャンセル" }));
      await screen.findByText(routine.prompt);
      measure();
      expect(await screen.findByRole("button", { name: "全文を表示" })).toBeTruthy();
    } finally {
      routine.prompt = original;
      vi.unstubAllGlobals();
    }
  });


  it("shows an unread count on the routine row", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return [routine];
        case "list_folders":
          return [];
        case "routine_pending_count":
          return 2;
        case "routine_pending_runs":
          return [
            { id: "run1", routineId: "r1", routineName: routine.name, startedAt: 1, pending: true },
            { id: "run2", routineId: "r1", routineName: routine.name, startedAt: 2, pending: true },
          ];
        case "routine_list_runs":
          return runs.map((row) => ({ ...row }));
        case "routine_open_run":
          return { ...(runs[0] ?? pendingRun), pending: false, readAt: 1 };
        case "routine_take_focus":
          return null;
        case "routine_running_id":
          return runningId;
        case "routine_running_progress":
          return null;
        default:
          return null;
      }
    });
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    expect(await screen.findByLabelText("未読 2")).toBeTruthy();
  });

  it("does not auto-open the first routine before take_focus resolves", async () => {
    const other = { ...routine, id: "r2", name: "夕方の確認" };
    const otherRun = {
      ...pendingRun,
      id: "run-b",
      routineId: "r2",
      result: "夕方の未読結果です。",
    };
    let releaseFocus: (value: { routineId: string; runId: string } | null) => void = () => {};
    const pendingFocus = new Promise<{ routineId: string; runId: string } | null>((resolve) => {
      releaseFocus = resolve;
    });
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; routineId?: string }) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return [routine, other];
        case "list_folders":
          return [];
        case "routine_pending_count":
          return pendingCount;
        case "routine_pending_runs":
          return pendingCount
            ? [
                { id: "run1", routineId: "r1", routineName: routine.name, startedAt: 1, pending: true },
                {
                  id: "run-b",
                  routineId: "r2",
                  routineName: other.name,
                  startedAt: 2,
                  pending: true,
                },
              ]
            : [];
        case "routine_running_progress":
          return null;
        case "routine_list_runs":
          return args?.routineId === "r2" ? [{ ...otherRun }] : runs.map((row) => ({ ...row }));
        case "routine_open_run": {
          pendingCount = Math.max(0, pendingCount - 1);
          if (args?.id === "run-b") {
            return { ...otherRun, pending: false, readAt: 1 };
          }
          const current = runs.find((row) => row.id === args?.id) ?? runs[0] ?? pendingRun;
          const opened = { ...current, pending: false, readAt: 1 };
          runs = runs.map((row) => (row.id === opened.id ? opened : row));
          return opened;
        }
        case "routine_take_focus":
          return pendingFocus;
        case "routine_running_id":
          return runningId;
        default:
          return null;
      }
    });
    pendingCount = 2;
    render(<Routines />);
    await waitFor(() => {
      expect(mockInvoke.mock.calls.some((call) => call[0] === "routine_take_focus")).toBe(true);
    });
    expect(mockInvoke.mock.calls.some((call) => call[0] === "routine_open_run")).toBe(false);
    releaseFocus({ routineId: "r2", runId: "run-b" });
    expect(await screen.findByText("夕方の未読結果です。")).toBeTruthy();
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "routine_open_run")).toEqual([
      ["routine_open_run", { id: "run-b" }],
    ]);
  });

  it("does not mark a newer unread result read after leaving edit mode", async () => {
    render(<Routines />);
    expect(await screen.findByText("新着が1件あります。")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    expect(await screen.findByText("行動予定を編集")).toBeTruthy();
    runs = [
      {
        ...pendingRun,
        id: "run2",
        startedAt: pendingRun.startedAt + 60,
        result: "編集中に届いた未読です。",
        pending: true,
      },
      { ...pendingRun, pending: false, readAt: 1 },
    ];
    pendingCount = 1;
    fireEvent.click(screen.getByRole("button", { name: "キャンセル" }));
    expect(await screen.findByRole("heading", { name: "毎朝のメール確認" })).toBeTruthy();
    listeners.get("routines-updated")?.();
    expect(await screen.findByLabelText("未読 1")).toBeTruthy();
    expect(screen.queryByText("編集中に届いた未読です。")).toBeNull();
    expect(
      mockInvoke.mock.calls.some(
        (call) => call[0] === "routine_open_run" && (call[1] as { id?: string })?.id === "run2",
      ),
    ).toBe(false);
  });

  it("clears the previous result as soon as another routine is selected", async () => {
    const other = { ...routine, id: "r2", name: "夕方の確認" };
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; routineId?: string }) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return [routine, other];
        case "list_folders":
          return [];
        case "routine_pending_count":
          return 0;
        case "routine_pending_runs":
          return [];
        case "routine_running_progress":
          return null;
        case "routine_list_runs":
          if (args?.routineId === "r2") {
            return [
              {
                ...pendingRun,
                id: "run-b",
                routineId: "r2",
                result: "夕方の結果です。",
                pending: false,
                readAt: 1,
              },
            ];
          }
          return [{ ...pendingRun, pending: false, readAt: 1 }];
        case "routine_open_run":
          if (args?.id === "run-b") {
            return {
              ...pendingRun,
              id: "run-b",
              routineId: "r2",
              result: "夕方の結果です。",
              pending: false,
              readAt: 1,
            };
          }
          return { ...pendingRun, pending: false, readAt: 1 };
        case "routine_take_focus":
          return null;
        case "routine_running_id":
          return null;
        default:
          return null;
      }
    });
    pendingCount = 0;
    runs = [{ ...pendingRun, pending: false, readAt: 1 }];
    render(<Routines />);
    expect(await screen.findByText("新着が1件あります。")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /夕方の確認/ }));
    expect(screen.queryByText("新着が1件あります。")).toBeNull();
    expect(await screen.findByText("夕方の結果です。")).toBeTruthy();
  });

  it("shows progress for a queued routine from routine-progress", async () => {
    const other = { ...routine, id: "r2", name: "夕方の確認" };
    mockInvoke.mockImplementation(async (cmd: string) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return [routine, other];
        case "list_folders":
          return [];
        case "routine_pending_count":
          return 0;
        case "routine_pending_runs":
          return [];
        case "routine_running_progress":
          return runningId ? { routineId: runningId, step: "索引を検索しています" } : null;
        case "routine_list_runs":
          return [];
        case "routine_take_focus":
          return null;
        case "routine_running_id":
          return runningId;
        default:
          return null;
      }
    });
    pendingCount = 0;
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    expect(screen.queryByRole("button", { name: "停止" })).toBeNull();
    runningId = "r2";
    listeners.get("routine-progress")?.({
      payload: { routineId: "r2", step: "ノートを書いています" },
    });
    expect(await screen.findByText(/実行中（夕方の確認）/)).toBeTruthy();
    expect(screen.getByText(/ノートを書いています/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "停止" })).toBeTruthy();
  });

  it("notes the read-only tool scope on the create form", async () => {
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    expect(
      screen.getByText(
        "使える道具は、読み取り専用の検索とファイル閲覧、ノートへの書き込みです。原本ファイルは変更しません。",
      ),
    ).toBeTruthy();
  });
});

describe("行動予定の削除", () => {
  async function askToDelete() {
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "削除" }));
    return screen.getByRole("alertdialog", { name: "行動予定を削除" });
  }

  function deleted() {
    return mockInvoke.mock.calls.filter((call) => call[0] === "routine_delete");
  }

  it("names the routine and the run history", async () => {
    const dialog = await askToDelete();
    expect(dialog.textContent).toContain("毎朝のメール確認");
    expect(dialog.textContent).toContain("すべての実行履歴");
    expect(dialog.textContent).toContain("原本ファイルは変わりません。");
    expect(deleted()).toHaveLength(0);
  });

  it.each(["キャンセル", "Escape"] as const)("keeps the routine on %s", async (answer) => {
    await askToDelete();
    await answerConfirm(answer);
    expect(deleted()).toHaveLength(0);
  });

  it("deletes the routine on 削除", async () => {
    await askToDelete();
    await answerConfirm("削除");
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("routine_delete", { id: "r1" }),
    );
  });

  it("resets the create form after the last routine is deleted", async () => {
    let listed = [routine];
    const base = mockInvoke.getMockImplementation()!;
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string }) => {
      if (cmd === "routine_list") return listed;
      if (cmd === "routine_delete") {
        listed = [];
        return null;
      }
      return base(cmd, args);
    });
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    fireEvent.change(screen.getByPlaceholderText("毎朝のメール確認"), {
      target: { value: "書きかけ" },
    });
    fireEvent.click(screen.getByRole("button", { name: "キャンセル" }));
    fireEvent.click(screen.getByRole("button", { name: "削除" }));
    await answerConfirm("削除");
    expect(await screen.findByText("行動予定はまだありません。")).toBeTruthy();
    expect((screen.getByPlaceholderText("毎朝のメール確認") as HTMLInputElement).value).toBe("");
    expect(screen.queryByText("未保存")).toBeNull();
  });
});

describe("行動予定の保存", () => {
  it("ignores a second Ctrl+S while the first save is still running", async () => {
    let release: (() => void) | undefined;
    const pending = new Promise<typeof routine>((resolve) => {
      release = () => resolve({ ...routine, id: "r2", name: "新しい予定" });
    });
    const base = mockInvoke.getMockImplementation()!;
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string }) => {
      if (cmd === "routine_create") return pending;
      return base(cmd, args);
    });
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    fireEvent.change(screen.getByPlaceholderText("毎朝のメール確認"), {
      target: { value: "新しい予定" },
    });
    fireEvent.change(screen.getByPlaceholderText("新着メールをまとめて"), {
      target: { value: "まとめて" },
    });
    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    fireEvent.keyDown(window, { key: "s", ctrlKey: true });
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "routine_create")).toHaveLength(1);
    release?.();
    await waitFor(() => {
      expect(mockInvoke.mock.calls.filter((call) => call[0] === "routine_create")).toHaveLength(1);
    });
  });
});

describe("行動予定の検索範囲と間隔", () => {
  const subfolder = "C:\\cases\\briefs";
  const mailPath = "mailfolder:受信トレイ";

  function mockScopes(saved?: { pathPrefix: string; minutes?: number }) {
    const rows = saved
      ? [
          {
            ...routine,
            id: "r-scope",
            name: "範囲つき",
            pathPrefix: saved.pathPrefix,
            scheduleKind: saved.minutes ? "interval" : "daily",
            scheduleJson: saved.minutes
              ? `{"kind":"interval","minutes":${saved.minutes}}`
              : routine.scheduleJson,
          },
        ]
      : [routine];
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; input?: { pathPrefix?: string } }) => {
      switch (cmd) {
        case "get_settings":
          return { fontSize: 14 };
        case "routine_list":
          return rows;
        case "list_folders":
          return [{ id: 1, path: "C:\\cases", enabled: true }];
        case "list_search_scopes":
          return {
            recent: [],
            scopes: [
              { path: "C:\\cases", label: "cases", isRoot: true },
              { path: subfolder, label: "briefs", isRoot: false },
            ],
          };
        case "mail_list_selected_folder_names":
          return ["受信トレイ"];
        case "routine_pending_count":
          return 0;
        case "routine_pending_runs":
          return [];
        case "routine_running_progress":
          return null;
        case "routine_list_runs":
          return [];
        case "routine_running_id":
          return null;
        case "routine_create":
          return {
            ...routine,
            id: "r-new",
            pathPrefix: args?.input?.pathPrefix ?? "",
          };
        case "routine_update":
          return rows[0];
        default:
          return null;
      }
    });
  }

  it("lets the create form pick a subfolder or a mail folder and keeps the saved value", async () => {
    mockScopes();
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    const scope = (await screen.findByLabelText("検索範囲")) as HTMLSelectElement;
    await waitFor(() => {
      expect([...scope.options].map((option) => option.value)).toEqual(
        expect.arrayContaining(["", "C:\\cases", subfolder, mailPath]),
      );
    });
    await waitFor(() => {
      expect([...scope.options].map((option) => option.textContent)).toEqual(
        expect.arrayContaining(["briefs（C:\\cases\\briefs）", "cases（C:\\cases）"]),
      );
    });

    fireEvent.change(screen.getByPlaceholderText("毎朝のメール確認"), {
      target: { value: "下位フォルダ" },
    });
    fireEvent.change(screen.getByPlaceholderText("新着メールをまとめて"), {
      target: { value: "要約して" },
    });
    fireEvent.change(scope, { target: { value: subfolder } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "routine_create",
        expect.objectContaining({
          input: expect.objectContaining({ pathPrefix: subfolder }),
        }),
      );
    });

    cleanup();
    mockScopes({ pathPrefix: subfolder });
    render(<Routines />);
    await screen.findByRole("heading", { name: "範囲つき" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    await waitFor(() => {
      expect((screen.getByLabelText("検索範囲") as HTMLSelectElement).value).toBe(subfolder);
    });

    cleanup();
    mockScopes();
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    const mailScope = (await screen.findByLabelText("検索範囲")) as HTMLSelectElement;
    await waitFor(() => {
      expect([...mailScope.options].map((option) => option.value)).toContain(mailPath);
    });
    fireEvent.change(screen.getByPlaceholderText("毎朝のメール確認"), {
      target: { value: "メール範囲" },
    });
    fireEvent.change(screen.getByPlaceholderText("新着メールをまとめて"), {
      target: { value: "まとめて" },
    });
    fireEvent.change(mailScope, { target: { value: mailPath } });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "routine_create",
        expect.objectContaining({
          input: expect.objectContaining({ pathPrefix: mailPath }),
        }),
      );
    });

    cleanup();
    mockScopes({ pathPrefix: mailPath });
    render(<Routines />);
    await screen.findByRole("heading", { name: "範囲つき" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    await waitFor(() => {
      expect((screen.getByLabelText("検索範囲") as HTMLSelectElement).value).toBe(mailPath);
    });

    cleanup();
    mockScopes({ pathPrefix: "c:/cases/briefs" });
    render(<Routines />);
    await screen.findByRole("heading", { name: "範囲つき" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    await waitFor(() => {
      expect((screen.getByLabelText("検索範囲") as HTMLSelectElement).value).toBe(subfolder);
    });
  });

  it("does not load search scopes on mount while pending runs are still loading", async () => {
    mockScopes();
    const base = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; input?: { pathPrefix?: string } }) => {
      if (cmd === "routine_pending_runs") {
        await new Promise((resolve) => setTimeout(resolve, 15));
        return [];
      }
      return base?.(cmd, args);
    });
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "list_search_scopes")).toHaveLength(0);
    expect(mockInvoke.mock.calls.filter((call) => call[0] === "mail_list_selected_folder_names")).toHaveLength(0);
  });

  it("loads search scopes only when the form opens", async () => {
    mockScopes();
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    const scopeCalls = () =>
      mockInvoke.mock.calls.filter((call) => call[0] === "list_search_scopes").length;
    const mailCalls = () =>
      mockInvoke.mock.calls.filter((call) => call[0] === "mail_list_selected_folder_names").length;
    expect(scopeCalls()).toBe(0);
    expect(mailCalls()).toBe(0);

    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    await screen.findByLabelText("検索範囲");
    await waitFor(() => {
      expect(scopeCalls()).toBe(1);
      expect(mailCalls()).toBe(1);
    });

    await act(async () => {
      listeners.get("routines-updated")?.();
      await Promise.resolve();
    });
    expect(scopeCalls()).toBe(1);
    expect(mailCalls()).toBe(1);

    fireEvent.click(screen.getByRole("button", { name: /毎朝のメール確認/ }));
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "編集" }));
    await screen.findByLabelText("検索範囲");
    await waitFor(() => {
      expect(scopeCalls()).toBe(2);
      expect(mailCalls()).toBe(2);
    });
  });

  it("reloads scope options for the first routine when 新規 is pressed or the window gains focus", async () => {
    let scopes = [
      { path: "C:\\cases", label: "cases", isRoot: true },
      { path: subfolder, label: "briefs", isRoot: false },
    ];
    mockScopes();
    const base = mockInvoke.getMockImplementation();
    mockInvoke.mockImplementation(async (cmd: string, args?: { id?: string; input?: { pathPrefix?: string } }) => {
      if (cmd === "routine_list") return [];
      if (cmd === "list_search_scopes") return { recent: [], scopes };
      return base?.(cmd, args);
    });
    render(<Routines />);
    await screen.findByRole("heading", { name: "行動予定を作成" });
    const scopeCalls = () =>
      mockInvoke.mock.calls.filter((call) => call[0] === "list_search_scopes").length;
    await waitFor(() => {
      expect(scopeCalls()).toBe(1);
    });

    scopes = [...scopes, { path: "C:\\cases\\later", label: "later", isRoot: false }];
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    await waitFor(() => {
      expect(scopeCalls()).toBe(2);
      expect(
        [...(screen.getByLabelText("検索範囲") as HTMLSelectElement).options].map((option) => option.value),
      ).toContain("C:\\cases\\later");
    });

    scopes = [...scopes, { path: "C:\\cases\\focused", label: "focused", isRoot: false }];
    await act(async () => {
      for (const handler of windowState.focusHandlers) handler({ payload: true });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(scopeCalls()).toBe(3);
      expect(
        [...(screen.getByLabelText("検索範囲") as HTMLSelectElement).options].map((option) => option.value),
      ).toContain("C:\\cases\\focused");
    });
  });

  it("rounds the interval only on blur or save", async () => {
    mockScopes();
    render(<Routines />);
    await screen.findByRole("heading", { name: "毎朝のメール確認" });
    fireEvent.click(screen.getByRole("button", { name: "新規" }));
    fireEvent.change(screen.getByLabelText("種類"), { target: { value: "interval" } });
    const interval = screen.getByLabelText("間隔（分）") as HTMLInputElement;
    fireEvent.change(interval, { target: { value: "1.6" } });
    expect(interval.value).toBe("1.6");
    fireEvent.blur(interval);
    expect(interval.value).toBe("2");

    fireEvent.change(interval, { target: { value: "0.2" } });
    expect(interval.value).toBe("0.2");
    expect(document.querySelector("form.routines-form")?.hasAttribute("novalidate")).toBe(true);
    expect(interval.getAttribute("step")).toBe("any");
    fireEvent.change(screen.getByPlaceholderText("毎朝のメール確認"), {
      target: { value: "間隔の予定" },
    });
    fireEvent.change(screen.getByPlaceholderText("新着メールをまとめて"), {
      target: { value: "確認して" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith(
        "routine_create",
        expect.objectContaining({
          input: expect.objectContaining({
            schedule: { kind: "interval", minutes: 1 },
          }),
        }),
      );
    });
  });
});
