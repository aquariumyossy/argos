import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ModelSwitcher from "./ModelSwitcher";

const { mockInvoke } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const first = { endpoint: 0, url: "http://localhost:1234/v1", models: ["model-a"] };
const second = { endpoint: 1, url: "http://gpu.example:8000/v1", models: ["model-b"] };

function mockChoices() {
  mockInvoke.mockImplementation(async (cmd: string, args?: { fetch?: boolean }) => {
    if (cmd !== "llm_model_choices") return null;
    return {
      activeEndpoint: 0,
      activeModel: "model-a",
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
    expect(mockInvoke).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "モデルの切り替え（使用中: model-a）" }));

    await screen.findByRole("button", { name: "model-c" });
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
});
