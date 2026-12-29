import { describe, expect, it } from "vitest";
import chatCss from "./chat.css?raw";

describe("top bar scope picker", () => {
  it("opens the top-bar popover downward and keeps it inside the viewport", () => {
    const bar = chatCss.match(/\.chat-main-bar\s*\{[^}]+\}/)?.[0] ?? "";
    const scope = chatCss.match(/\.chat-main-bar \.chat-scope\s*\{[^}]+\}/)?.[0] ?? "";
    const block = chatCss.match(/\.chat-main-bar \.chat-scope-picker\s*\{[^}]+\}/)?.[0] ?? "";
    expect(bar).toContain("position: relative");
    expect(scope).toContain("position: static");
    expect(block).toContain("top: calc(100% + 6px)");
    expect(block).toContain("bottom: auto");
    expect(block).toContain("left: auto");
    expect(block).toContain("right: 16px");
    expect(block).toContain("width: min(480px, calc(100% - 32px))");
    expect(block).toContain("max-width: calc(100% - 32px)");
  });

  it("dims only the inactive scope trigger, not the popover", () => {
    expect(chatCss).toContain(".chat-main-scope.is-inactive .chat-tpl");
    expect(chatCss).not.toMatch(/\.chat-main-scope\.is-inactive\s*\{[^}]*opacity:\s*0\.45/);
  });

  it("lets the top bar wrap so timeline and output stay reachable on a narrow chat", () => {
    const block = chatCss.match(/\.chat-main-bar\s*\{[^}]+\}/)?.[0] ?? "";
    expect(block).toContain("flex-wrap: wrap");
  });

  it("scales the scope picker close button with the window font size", () => {
    const block = chatCss.match(/\.chat-scope-picker-close\s*\{[^}]+\}/)?.[0] ?? "";
    expect(block).toContain("width: calc(24 * 1rem / 14)");
    expect(block).toContain("height: calc(24 * 1rem / 14)");
    expect(block).toContain("font-size: calc(15 * 1rem / 14)");
  });
});
