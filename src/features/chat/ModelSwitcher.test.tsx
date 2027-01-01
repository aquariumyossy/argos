import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ModelSwitcher from "./ModelSwitcher";

type Handler = () => void;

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

const first = { endpoint: 0, url: "http://localhost:1234/v1", models: ["model-a"] };
const second = { endpoint: 1, url: "http://gpu.example:8000/v1", models: ["model-b"] };

function mockChoices(subagentEndpoint: number | null = null, subagentModel = "") {
  mockInvoke.mockImplementation(async (cmd: string, args?: { fetch?: boolean }) => {
    if (cmd !== "llm_model_choices") return null;
    return {
      activeEndpoint: 0,
      activeModel: "model-a",
      subagentEndpoint,
      subagentModel,
      groups: args?.fetch
        ? [{ ...first, models: ["model-a", "model-c"] }, second]
        : [first, second],
    };
  });
}

describe("ModelSwitcher", () => {
  beforeEach(() => {
    mockInvoke.mockReset();
  });

  afterEach(() => {
    cleanup();
    listeners.clear();
  });

  it("lists each server's models and saves the picked one", async () => {
    mockChoices();
    const onSelected = vi.fn();
    render(
      <ModelSwitcher
        model="model-a"
        threadId="t1"
        disabled={false}
        onSelected={onSelected}
        onError={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "モデルの切り替え（使用中: model-a）" }));

    await screen.findByRole("button", { name: "model-c" });
    expect(screen.getByRole("tab", { name: "メイン" })).toBeTruthy();
    expect(screen.getByRole("tab", { name: "サブ" })).toBeTruthy();
    expect(screen.getByText("接続先 2（gpu.example:8000）")).toBeTruthy();
    expect(
      screen.getByRole("button", { name: "model-a", pressed: true }),
    ).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "model-b", pressed: false }));
    await waitFor(() => expect(onSelected).toHaveBeenCalled());
    expect(mockInvoke).toHaveBeenCalledWith("llm_select_model", {
      endpoint: 1,
      url: second.url,
      model: "model-b",
    });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("closes on Escape and reports a refused pick", async () => {
    mockChoices();
    const onError = vi.fn();
    render(
      <ModelSwitcher
        model="model-a"
        threadId={null}
        disabled={false}
        onSelected={vi.fn()}
        onError={onError}
      />,
    );
    const trigger = screen.getByRole("button", { name: /モデルの切り替え/ });
    fireEvent.click(trigger);
    await screen.findByRole("button", { name: "model-c" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();

    fireEvent.click(trigger);
    const option = await screen.findByRole("button", { name: "model-c" });
    mockInvoke.mockRejectedValueOnce("接続先の設定が変わりました。");
    fireEvent.click(option);
    await waitFor(() => expect(onError).toHaveBeenCalledWith("接続先の設定が変わりました。"));
  });

  it("switches to the sub tab, saves an explicit subagent model, and can turn it off", async () => {
    mockChoices();
    const onSelected = vi.fn();
    render(
      <ModelSwitcher
        model="model-a"
        threadId="t1"
        disabled={false}
        onSelected={onSelected}
        onError={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "モデルの切り替え（使用中: model-a）" }));
    await screen.findByRole("tab", { name: "サブ" });
    fireEvent.click(screen.getByRole("tab", { name: "サブ" }));
    expect(screen.getByText("調査や文書作業を別モデルへ分担します")).toBeTruthy();
    expect(screen.getByRole("button", { name: "使わない", pressed: true })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "model-c" }));
    await waitFor(() => expect(onSelected).toHaveBeenCalled());
    expect(mockInvoke).toHaveBeenCalledWith("llm_select_subagent_model", {
      endpoint: 0,
      url: first.url,
      model: "model-c",
    });
    expect(mockInvoke).not.toHaveBeenCalledWith(
      "llm_select_model",
      expect.anything(),
    );

    cleanup();
    mockChoices(0, "model-c");
    render(
      <ModelSwitcher
        model="model-a"
        threadId="t1"
        disabled={false}
        onSelected={onSelected}
        onError={vi.fn()}
      />,
    );
    const withSub = await screen.findByRole("button", {
      name: "モデルの切り替え（使用中: model-a、サブ: model-c）",
    });
    fireEvent.click(withSub);
    fireEvent.click(await screen.findByRole("tab", { name: "サブ" }));
    expect(screen.getByRole("button", { name: "model-c", pressed: true })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "使わない" }));
    await waitFor(() =>
      expect(mockInvoke).toHaveBeenCalledWith("llm_clear_subagent"),
    );
  });

  it("refreshes the subagent label after a settings update", async () => {
    let subagentEndpoint: number | null = 0;
    let subagentModel = "model-c";
    mockInvoke.mockImplementation(async (cmd: string, args?: { fetch?: boolean }) => {
      if (cmd !== "llm_model_choices") return null;
      return {
        activeEndpoint: 0,
        activeModel: "model-a",
        subagentEndpoint,
        subagentModel,
        groups: args?.fetch
          ? [{ ...first, models: ["model-a", "model-c"] }, second]
          : [first, second],
      };
    });
    render(
      <ModelSwitcher
        model="model-a"
        threadId="t1"
        disabled={false}
        onSelected={vi.fn()}
        onError={vi.fn()}
      />,
    );
    await screen.findByRole("button", {
      name: "モデルの切り替え（使用中: model-a、サブ: model-c）",
    });
    await waitFor(() => expect(listeners.get("settings-updated")).toBeTypeOf("function"));

    subagentEndpoint = null;
    subagentModel = "";
    listeners.get("settings-updated")?.();
    await screen.findByRole("button", { name: "モデルの切り替え（使用中: model-a）" });
    expect(screen.queryByText(/サブ /)).toBeNull();

    subagentEndpoint = 0;
    subagentModel = "model-c";
    listeners.get("settings-updated")?.();
    await screen.findByRole("button", {
      name: "モデルの切り替え（使用中: model-a、サブ: model-c）",
    });
    expect(screen.getByText("サブ model-c")).toBeTruthy();
  });
});
