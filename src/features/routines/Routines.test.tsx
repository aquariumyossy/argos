import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Routines from "./Routines";
import { answerConfirm } from "../../components/confirmDialogTestHelpers";

const { mockInvoke, listeners, mockWriteText } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, () => void>(),
  mockWriteText: vi.fn(),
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
  listeners.clear();
  mockInvoke.mockReset();
  mockWriteText.mockReset();
  mockWriteText.mockResolvedValue(undefined);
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
        return pendingCount
          ? [{ id: "run1", routineId: "r1", routineName: routine.name, startedAt: 1, pending: true }]
          : [];
      case "routine_running_progress":
        return runningId ? { routineId: runningId, step: "索引を検索しています" } : null;
      case "routine_list_runs":
        return runs.map((row) => ({ ...row }));
      case "routine_open_run": {
        pendingCount = 0;
        const opened = { ...(runs[0] ?? pendingRun), pending: false, readAt: 1 };
        runs = [opened];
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

  it("keeps header actions on one line", async () => {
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
});
