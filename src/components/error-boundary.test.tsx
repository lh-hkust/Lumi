import { describe, expect, it } from "vitest";
import { renderToString } from "react-dom/server";
import { createElement } from "react";

import { ErrorBoundary } from "@/components/error-boundary";

describe("ErrorBoundary — renderToString smoke test", () => {
  it("renders children normally when no error", () => {
    const html = renderToString(
      createElement(ErrorBoundary, null, createElement("div", { id: "child" }, "hello")),
    );
    expect(html).toContain("hello");
  });

  it("getDerivedStateFromError captures the error into state", () => {
    const error = new Error("boom");
    const state = ErrorBoundary.getDerivedStateFromError(error);
    expect(state.error).toBe(error);
  });

  it("getDerivedStateFromError returns null-free state (never loses the error)", () => {
    const state = ErrorBoundary.getDerivedStateFromError(new Error("test"));
    expect(state.error).not.toBeNull();
    expect(state.error?.message).toBe("test");
  });

  it("renders the default fallback when state.error is set (simulated)", () => {
    // Directly test the default render path by creating an instance
    // with a pre-set error state (bypassing the throw that renderToString
    // would re-throw in React 19 SSR).
    const boundary = new ErrorBoundary({ children: null });
    boundary.state = { error: new Error("simulated") };
    const html = renderToString(createElement("div", { "data-out": true }, boundary.render()));
    // The error message is rendered in the fallback card.
    expect(html).toContain("simulated");
    // The retry button is present (the reset action).
    expect(html).toContain("button");
  });
});
