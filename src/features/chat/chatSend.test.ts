import { describe, expect, it } from "vitest";
import { shouldReusePrompt, shouldSteer } from "./chatSend";

const user = (content: string) => ({ role: "user", content });
const assistant = (content: string) => ({ role: "assistant", content });

describe("send while generating", () => {
  it("steers only a new draft on the thread that is generating", () => {
    expect(shouldSteer(true, "draft")).toBe(true);
    expect(shouldSteer(true, "resend")).toBe(false);
    expect(shouldSteer(false, "draft")).toBe(false);
  });
});

describe("resend reuse", () => {
  it("reuses the prompt already shown at the end", () => {
    const messages = [user("最初の質問"), assistant("答え")];
    expect(shouldReusePrompt("resend", "最初の質問", messages)).toBe(true);
    expect(shouldReusePrompt("resend", "  最初の質問  ", messages)).toBe(true);
  });

  it("does not reuse when the latest user prompt is different", () => {
    const messages = [user("最初の質問"), assistant("答え"), user("次の質問")];
    expect(shouldReusePrompt("resend", "最初の質問", messages)).toBe(false);
  });

  it("does not reuse a normal send of the same words", () => {
    expect(shouldReusePrompt("draft", "最初の質問", [user("最初の質問")])).toBe(false);
  });
});
