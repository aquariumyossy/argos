import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useConfirm, type ConfirmRequest } from "./ConfirmDialog";
import { answerConfirm } from "./confirmDialogTestHelpers";

afterEach(() => {
  cleanup();
});

const deletion: ConfirmRequest = {
  title: "ノートを削除",
  target: "打合せメモ",
  message: "このノートを削除します。\n原本ファイルは変わりません。",
  confirmLabel: "削除",
  destructive: true,
};

function Harness({
  request,
  onAnswer,
}: {
  request: ConfirmRequest;
  onAnswer: (ok: boolean) => void;
}) {
  const { confirm, confirmDialog } = useConfirm();
  return (
    <div>
      <button type="button" onClick={() => void confirm(request).then(onAnswer)}>
        開く
      </button>
      {confirmDialog}
    </div>
  );
}

function open(request: ConfirmRequest = deletion) {
  const onAnswer = vi.fn();
  render(<Harness request={request} onAnswer={onAnswer} />);
  const trigger = screen.getByRole("button", { name: "開く" });
  trigger.focus();
  fireEvent.click(trigger);
  return { onAnswer, trigger };
}

describe("ConfirmDialog", () => {
  it("is a labelled alert dialog that names the target and focuses キャンセル", () => {
    open();
    const dialog = screen.getByRole("alertdialog", { name: "ノートを削除" });
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    const describedBy = dialog.getAttribute("aria-describedby") ?? "";
    const description = document.getElementById(describedBy)?.textContent ?? "";
    expect(description).toContain("打合せメモ");
    expect(description).toContain("原本ファイルは変わりません。");
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "キャンセル" }));
    expect(screen.getByRole("button", { name: "削除" }).classList.contains("is-danger")).toBe(true);
  });

  it("focuses the verb button when nothing is destroyed", () => {
    open({ title: "全文を読み込む", message: "読み込みます。", confirmLabel: "読み込む" });
    const load = screen.getByRole("button", { name: "読み込む" });
    expect(load.classList.contains("is-primary")).toBe(true);
    expect(document.activeElement).toBe(load);
  });

  it("answers no on キャンセル and returns focus to the trigger", async () => {
    const { onAnswer, trigger } = open();
    await answerConfirm("キャンセル");
    expect(onAnswer).toHaveBeenCalledWith(false);
    expect(document.activeElement).toBe(trigger);
  });

  it("answers no on Esc without letting the window behind see the key", async () => {
    const behind = vi.fn();
    window.addEventListener("keydown", behind);
    const { onAnswer } = open();
    await answerConfirm("Escape");
    expect(onAnswer).toHaveBeenCalledWith(false);
    expect(behind).not.toHaveBeenCalled();
    window.removeEventListener("keydown", behind);
  });

  it("answers no on a backdrop click and ignores clicks inside", async () => {
    const { onAnswer } = open();
    const dialog = screen.getByRole("alertdialog");
    fireEvent.mouseDown(dialog);
    fireEvent.click(dialog);
    expect(screen.getByRole("alertdialog")).toBeTruthy();

    const backdrop = dialog.parentElement!;
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    await waitFor(() => expect(onAnswer).toHaveBeenCalledWith(false));
  });

  it("keeps Tab inside the dialog", () => {
    open();
    const cancel = screen.getByRole("button", { name: "キャンセル" });
    const remove = screen.getByRole("button", { name: "削除" });
    fireEvent.keyDown(cancel, { key: "Tab" });
    expect(document.activeElement).toBe(remove);
    fireEvent.keyDown(remove, { key: "Tab" });
    expect(document.activeElement).toBe(cancel);
  });

  it("answers yes only from the verb button", async () => {
    const { onAnswer } = open();
    await answerConfirm("削除");
    expect(onAnswer).toHaveBeenCalledWith(true);
  });
});
