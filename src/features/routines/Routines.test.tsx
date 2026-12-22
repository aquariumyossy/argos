import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import Routines from "./Routines";

const { mockInvoke, listeners } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
  listeners: new Map<string, () => void>(),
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
      case "routine_list_runs":
        return runs.map((row) => ({ ...row }));
      case "routine_open_run":
        pendingCount = 0;
        runs = [{ ...pendingRun, pending: false, readAt: 1 }];
        return runs[0];
      case "routine_set_enabled":
        return { ...routine, enabled: false };
      case "routine_run_now":
        runningId = "r1";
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
    fireEvent.click(await screen.findByRole("button", { name: "停止" }));
    await waitFor(() => {
      expect(mockInvoke).toHaveBeenCalledWith("routine_cancel_running");
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "停止" })).toBeNull();
    });
  });
});
