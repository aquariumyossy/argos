import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import PromptLibrary from "./PromptLibrary";
import { INITIAL_PROMPTS } from "./savedPrompts";
import { answerConfirm } from "../../components/confirmDialogTestHelpers";

describe("PromptLibrary", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    localStorage.clear();
  });

  function openLibrary(text = "") {
    const onRecall = vi.fn();
    render(<PromptLibrary text={text} disabled={false} onRecall={onRecall} />);
    fireEvent.click(screen.getByRole("button", { name: "プロンプトの保存と呼出" }));
    return onRecall;
  }

  async function deletePrompt(title: string) {
    fireEvent.click(screen.getByRole("button", { name: `${title} を削除` }));
    await answerConfirm("削除");
  }

  it("names the library プロンプト and recalls an initial prompt", () => {
    const onRecall = openLibrary("下書き");
    expect(screen.getByRole("button", { name: "プロンプトの保存と呼出" }).textContent).toBe(
      "プロンプト",
    );
    expect(screen.getByRole("dialog", { name: "プロンプト" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "このプロンプトを保存" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "初期状態に戻す" })).toBeTruthy();
    for (const spec of INITIAL_PROMPTS) {
      expect(screen.getByText(spec.title)).toBeTruthy();
    }
    fireEvent.click(screen.getByText("要約"));
    expect(screen.getByText("今のプロンプトを置き換えます")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "呼び出す" }));
    expect(onRecall).toHaveBeenCalledWith(INITIAL_PROMPTS[0].body);
  });

  it("edits and deletes an initial prompt, then restore keeps a prompt the user saved", async () => {
    openLibrary("自分用の依頼");
    fireEvent.click(screen.getByRole("button", { name: "このプロンプトを保存" }));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await deletePrompt("要約");
    fireEvent.click(screen.getByRole("button", { name: "要点 を編集" }));
    fireEvent.change(screen.getByRole("textbox", { name: "プロンプト" }), {
      target: { value: "書き換えた要点" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(screen.getByText("書き換えた要点")).toBeTruthy();
    expect(screen.queryByText("要約")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "初期状態に戻す" }));
    expect(screen.queryByText("書き換えた要点")).toBeNull();
    expect(screen.getByText("要約")).toBeTruthy();
    expect(screen.getByText(INITIAL_PROMPTS[1].body)).toBeTruthy();
    expect(screen.getByText("自分用の依頼")).toBeTruthy();

    await deletePrompt("時系列");
    fireEvent.click(screen.getByRole("button", { name: "プロンプトの保存と呼出" }));
    fireEvent.click(screen.getByRole("button", { name: "プロンプトの保存と呼出" }));
    expect(screen.queryByText("時系列")).toBeNull();
    expect(screen.getByText("自分用の依頼")).toBeTruthy();
    expect(screen.getByText("要約")).toBeTruthy();
  });

  it.each(["キャンセル", "Escape"] as const)(
    "keeps the prompt and the library open on %s",
    async (answer) => {
      openLibrary();
      fireEvent.click(screen.getByRole("button", { name: "要約 を削除" }));
      expect(screen.getByRole("alertdialog").textContent).toContain("要約");
      await answerConfirm(answer);
      expect(screen.getByRole("dialog", { name: "プロンプト" })).toBeTruthy();
      expect(screen.getByRole("button", { name: "要約 を削除" })).toBeTruthy();
    },
  );

  it("shows an empty library after every prompt is deleted, and restore brings the initial prompts back", async () => {
    openLibrary();
    for (const spec of INITIAL_PROMPTS) {
      await deletePrompt(spec.title);
    }
    expect(screen.getByText("保存したプロンプトはまだありません。")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "初期状態に戻す" }));
    expect(screen.queryByText("保存したプロンプトはまだありません。")).toBeNull();
    for (const spec of INITIAL_PROMPTS) {
      expect(screen.getByText(spec.title)).toBeTruthy();
    }
  });
});
