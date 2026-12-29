import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { ChatContextQuiet } from "./ChatContextQuiet";
import { contextMeterLabel, contextMeterLimit } from "./contextEstimate";

afterEach(() => {
  cleanup();
});

describe("ChatContextQuiet", () => {
  it("shows thinking budget in the detail without repeating the meter", () => {
    const limit = contextMeterLimit(131_072);
    const meter = contextMeterLabel(10, limit);
    render(
      <ChatContextQuiet
        used={10}
        limit={limit}
        nearBudget={false}
        thinkingBudget={{ state: "unset" }}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: /コンテキストの目安/ }));
    const detail = document.querySelector(".chat-context-detail");
    expect(detail?.textContent).toBe("思考の上限は未設定");
    expect(detail?.textContent).not.toContain(meter);
    expect(screen.getByRole("button", { name: /コンテキストの目安/ }).textContent).toBe(meter);
  });

  it("keeps the near-limit warning in the detail without repeating the meter", () => {
    const limit = contextMeterLimit(131_072);
    const meter = contextMeterLabel(limit, limit);
    render(
      <ChatContextQuiet
        used={limit}
        limit={limit}
        nearBudget
        thinkingBudget={{ state: "set", tokens: 2048 }}
      />,
    );
    const detail = document.querySelector(".chat-context-detail");
    expect(detail?.textContent).toContain("思考の上限 2,048 トークン");
    expect(detail?.textContent).toContain("上限に近いので、新しい会話に切り替えてください。");
    expect(detail?.textContent).not.toContain(meter);
  });
});
