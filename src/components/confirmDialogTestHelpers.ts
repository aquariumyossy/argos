import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect } from "vitest";

export type ConfirmAnswer = "キャンセル" | "Escape" | "削除" | "上書き" | "読み込む";

/** Answer the open confirmation dialog and wait for it to close. */
export async function answerConfirm(answer: ConfirmAnswer): Promise<void> {
  const dialog = await screen.findByRole("alertdialog");
  if (answer === "Escape") {
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
  } else {
    fireEvent.click(within(dialog).getByRole("button", { name: answer }));
  }
  await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
}
