import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AssistantBody } from "./AssistantBody";

const answer = ["結論です。", "", "```choices", "条文でまとめる", "表にする", "```"].join("\n");

afterEach(() => {
  cleanup();
});

describe("chat choice buttons", () => {
  it("renders wrapped accent chips and fills the composer without sending", () => {
    const onChoice = vi.fn();
    render(
      <AssistantBody
        text={answer}
        citeNos={new Set()}
        onCite={() => {}}
        onChoice={onChoice}
      />,
    );
    const choices = document.querySelector(".chat-choices");
    expect(choices).toBeTruthy();
    const buttons = screen.getAllByRole("button");
    expect(buttons.map((button) => button.textContent?.replace("›", "").trim())).toEqual([
      "条文でまとめる",
      "表にする",
    ]);
    for (const button of buttons) {
      expect(button.className).toContain("chat-choice");
      expect(button.querySelector(".chat-choice-chevron")?.textContent).toBe("›");
    }
    fireEvent.click(buttons[0]!);
    expect(onChoice).toHaveBeenCalledTimes(1);
    expect(onChoice).toHaveBeenCalledWith("条文でまとめる");
  });

  it("does not apply a choice while choices are disabled", () => {
    const onChoice = vi.fn();
    render(
      <AssistantBody
        text={answer}
        citeNos={new Set()}
        onCite={() => {}}
        onChoice={onChoice}
        choicesDisabled
      />,
    );
    const button = screen.getByRole("button", { name: /条文でまとめる/ });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button);
    expect(onChoice).not.toHaveBeenCalled();
  });
});
