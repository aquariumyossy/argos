import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { PreviewBodyBoundary } from "./PreviewBodyBoundary";

function Boom(): never {
  throw new Error("preview failed");
}

describe("preview body boundary", () => {
  it("shows a message when the body throws", () => {
    const error = console.error;
    console.error = () => {};
    try {
      render(
        <PreviewBodyBoundary>
          <Boom />
        </PreviewBodyBoundary>,
      );
      expect(screen.getByText("本文を表示できませんでした")).toBeTruthy();
    } finally {
      console.error = error;
    }
  });
});