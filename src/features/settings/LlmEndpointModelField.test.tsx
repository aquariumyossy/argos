import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LlmEndpointModelField } from "./LlmEndpointModelField";

describe("LlmEndpointModelField", () => {
  afterEach(() => {
    cleanup();
  });

  it("shows the full discovered list via ▼ while a model is already entered", () => {
    const onChange = vi.fn();
    const { container } = render(
      <LlmEndpointModelField
        endpointIndex={0}
        value="model-a"
        options={["model-a", "model-b", "model-c"]}
        onChange={onChange}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 のモデル一覧を表示" }));
    expect(screen.getByRole("listbox", { name: "接続先 1 のモデル" })).toBeTruthy();
    expect(screen.getAllByRole("option").map((node) => node.textContent)).toEqual([
      "model-a",
      "model-b",
      "model-c",
    ]);
    expect(screen.getByRole("option", { name: "model-a" }).className).toContain("is-selected");

    fireEvent.click(screen.getByRole("option", { name: "model-b" }));
    expect(onChange).toHaveBeenCalledWith("model-b");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(container.querySelector(".llm-model-field-picker")?.getAttribute("aria-expanded")).toBe(
      "false",
    );
  });

  it("keeps free-text editing without showing ▼ until options exist", () => {
    const onChange = vi.fn();
    const { rerender } = render(
      <LlmEndpointModelField endpointIndex={1} value="" options={[]} onChange={onChange} />,
    );

    const input = screen.getByRole("combobox", { name: "接続先 2 のモデル" }) as HTMLInputElement;
    expect(screen.queryByRole("button", { name: "接続先 2 のモデル一覧を表示" })).toBeNull();
    fireEvent.change(input, { target: { value: "custom-model" } });
    expect(onChange).toHaveBeenCalledWith("custom-model");

    rerender(
      <LlmEndpointModelField
        endpointIndex={1}
        value="custom-model"
        options={["server-one", "server-two"]}
        onChange={onChange}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "接続先 2 のモデル一覧を表示" }));
    expect(screen.getAllByRole("option").map((node) => node.textContent)).toEqual([
      "server-one",
      "server-two",
    ]);
    fireEvent.change(screen.getByRole("combobox", { name: "接続先 2 のモデル" }), {
      target: { value: "hand-typed" },
    });
    expect(onChange).toHaveBeenCalledWith("hand-typed");
  });

  it("closes the listbox on Escape after opening via ▼ with focus on the button or an option", () => {
    render(
      <LlmEndpointModelField
        endpointIndex={0}
        value="model-a"
        options={["model-a", "model-b"]}
        onChange={vi.fn()}
      />,
    );

    const picker = screen.getByRole("button", { name: "接続先 1 のモデル一覧を表示" });
    fireEvent.click(picker);
    expect(screen.getByRole("listbox", { name: "接続先 1 のモデル" })).toBeTruthy();

    fireEvent.keyDown(picker, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();

    fireEvent.click(picker);
    const option = screen.getByRole("option", { name: "model-b" });
    option.focus();
    fireEvent.keyDown(option, { key: "Escape" });
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("closes on outside click and Escape without coupling two fields", () => {
    const onFirst = vi.fn();
    const onSecond = vi.fn();
    render(
      <div>
        <LlmEndpointModelField
          endpointIndex={0}
          value="a"
          options={["a", "b"]}
          onChange={onFirst}
        />
        <LlmEndpointModelField
          endpointIndex={1}
          value="x"
          options={["x", "y"]}
          onChange={onSecond}
        />
        <button type="button">
          外側
        </button>
      </div>,
    );

    fireEvent.click(screen.getByRole("button", { name: "接続先 1 のモデル一覧を表示" }));
    fireEvent.click(screen.getByRole("button", { name: "接続先 2 のモデル一覧を表示" }));
    expect(screen.getAllByRole("listbox")).toHaveLength(2);

    fireEvent.mouseDown(screen.getByRole("button", { name: "外側" }));
    expect(screen.queryByRole("listbox")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "接続先 2 のモデル一覧を表示" }));
    expect(screen.getAllByRole("listbox")).toHaveLength(1);
    fireEvent.keyDown(screen.getByRole("combobox", { name: "接続先 2 のモデル" }), {
      key: "Escape",
    });
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(onFirst).not.toHaveBeenCalled();
    expect(onSecond).not.toHaveBeenCalled();
  });
});