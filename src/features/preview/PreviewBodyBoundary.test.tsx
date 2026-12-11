import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PreviewBodyBoundary } from "./PreviewBodyBoundary";

function Boom(): never {
  throw new Error("preview failed");
}

describe("preview body boundary", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("shows a message when the body throws", () => {
    const spy = vi.spyOn(console, "error").mockImplementation(() => {});
    render(
      <PreviewBodyBoundary>
        <Boom />
      </PreviewBodyBoundary>,
    );
    expect(screen.getByText("本文を表示できませんでした")).toBeTruthy();
    expect(
      spy.mock.calls.some(
        (args) =>
          args[0] instanceof Error &&
          args[0].message === "preview failed" &&
          args[1] != null &&
          typeof args[1] === "object" &&
          "componentStack" in args[1],
      ),
    ).toBe(true);
  });
});