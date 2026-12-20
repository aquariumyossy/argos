import { describe, expect, it } from "vitest";
import chatCss from "./chat.css?raw";

describe("chat answer layout", () => {
  it("centers normal prose and lets tables and code run wider", () => {
    expect(chatCss).toContain("--chat-prose-max: 730px");
    expect(chatCss).toContain("--chat-wide-max: 960px");
    expect(chatCss).toMatch(/\.chat-msg\.assistant \.chat-msg-body \{[^}]*margin-left: auto;/s);
    expect(chatCss).toContain(".chat-table-frame");
    expect(chatCss).toContain(".chat-code-block");
  });
});
