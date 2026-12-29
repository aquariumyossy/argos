import { describe, expect, it } from "vitest";
import chatCss from "./chat.css?raw";

describe("top bar scope picker", () => {
  it("opens the top-bar popover downward and keeps it inside the viewport", () => {
    const block = chatCss.match(/\.chat-main-bar \.chat-scope-picker\s*\{[^}]+\}/)?.[0] ?? "";
    expect(block).toContain("top: calc(100% + 6px)");
    expect(block).toContain("bottom: auto");
    expect(block).toContain("right: 0");
    expect(block).toContain("max-width: calc(100vw - 32px)");
  });

  it("dims only the inactive scope trigger, not the popover", () => {
    expect(chatCss).toContain(".chat-main-scope.is-inactive .chat-tpl");
    expect(chatCss).not.toMatch(/\.chat-main-scope\.is-inactive\s*\{[^}]*opacity:\s*0\.45/);
  });

  it("lets the top bar wrap so timeline and output stay reachable on a narrow chat", () => {
    const block = chatCss.match(/\.chat-main-bar\s*\{[^}]+\}/)?.[0] ?? "";
    expect(block).toContain("flex-wrap: wrap");
  });
});
