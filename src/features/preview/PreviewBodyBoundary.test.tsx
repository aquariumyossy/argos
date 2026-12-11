import { useState } from "react";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PreviewBodyBoundary } from "./PreviewBodyBoundary";

function Boom(): never {
  throw new Error("preview failed");
}

describe("preview body boundary", () => {
  afterEach(() => {
    cleanup();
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

  it("recovers on the next hit and does not remount when nothing failed", () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    let mounts = 0;
    function Probe({ boom }: { boom: boolean }) {
      const [n] = useState(() => {
        mounts += 1;
        return mounts;
      });
      if (boom) throw new Error("preview failed");
      return <span>child {n}</span>;
    }

    const { rerender } = render(
      <PreviewBodyBoundary resetKey="hit-1">
        <Probe boom={false} />
      </PreviewBodyBoundary>,
    );
    expect(screen.getByText("child 1")).toBeTruthy();
    expect(mounts).toBe(1);

    rerender(
      <PreviewBodyBoundary resetKey="hit-2">
        <Probe boom={false} />
      </PreviewBodyBoundary>,
    );
    expect(screen.getByText("child 1")).toBeTruthy();
    expect(mounts).toBe(1);

    rerender(
      <PreviewBodyBoundary resetKey="hit-2">
        <Probe boom />
      </PreviewBodyBoundary>,
    );
    expect(screen.getByText("本文を表示できませんでした")).toBeTruthy();

    rerender(
      <PreviewBodyBoundary resetKey="hit-2">
        <Probe boom={false} />
      </PreviewBodyBoundary>,
    );
    expect(screen.getByText("本文を表示できませんでした")).toBeTruthy();

    rerender(
      <PreviewBodyBoundary resetKey="hit-3">
        <Probe boom={false} />
      </PreviewBodyBoundary>,
    );
    expect(screen.getByText("child 2")).toBeTruthy();
    expect(screen.queryByText("本文を表示できませんでした")).toBeNull();
  });
});