import { createElement, type ReactNode } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it, vi } from "vitest";

import zhCN from "@/locales/zh-CN.json";

import {
  initialFollowingState,
  followingReducer,
  showingLoadFailure,
  showingTrueEmpty,
  type FollowingSelectionState,
} from "@/lib/following-state";
import type { FollowedAuthor } from "@/lib/acquisition";

// T U.11's J7 failure-state component tests (U11-A3): the dialog's
// two empty branches split on the state machine's faces — a failed
// INITIAL pull (error card + retry entry, the search box HIDDEN —
// feedback #5's misleading affordance removed) vs a genuinely empty
// list (the pull succeeded, the search box KEPT).
//
// Rendering: Radix's Dialog renders through a DOM portal that produces
// nothing under SSR (no document), so the UI dialog layer is mocked
// into plain in-place div wrappers — the same stance as mocking
// `@tauri-apps/api/core` (the library-sample-link suite's precedent):
// the *presentation branches under test* (this component's own
// conditional render) need no portal semantics, only the tree. The
// copy assertions run against the shipped zh-CN resources (the
// library-browser suite's locale-JSON reference mode — no CJK literal
// in this TS source, the i18n gate stays clean).

vi.mock("@/components/ui/dialog", () => {
  // In-place wrappers over the mocked layer's own children: the
  // dialog tree renders inline under SSR.
  const passthrough = (slot: string) => {
    const wrapper = ({ children }: { children?: ReactNode }) =>
      createElement("div", { "data-mock-slot": slot }, children);
    return wrapper;
  };
  return {
    Dialog: ({ children, open }: { children?: ReactNode; open?: boolean }) =>
      open ? createElement("div", { "data-mock-slot": "dialog" }, children) : null,
    DialogTrigger: passthrough("trigger"),
    DialogClose: passthrough("close"),
    DialogPortal: passthrough("portal"),
    DialogOverlay: passthrough("overlay"),
    // `closeLabel` is destructured only to keep it OUT of `...rest` (the real
    // DialogContent spends it on the close button's label; forwarded, it would
    // land on the wrapper div as an unknown DOM attribute). The `void` read
    // marks the discard as intentional for no-unused-vars — this repo's config
    // leaves `ignoreRestSiblings` off — without touching the rendered output.
    DialogContent: ({
      children,
      closeLabel,
      ...rest
    }: {
      children?: ReactNode;
      closeLabel?: string;
      [key: string]: unknown;
    }) => {
      void closeLabel;
      return createElement("div", { "data-mock-slot": "content", ...rest }, children);
    },
    DialogHeader: passthrough("header"),
    DialogFooter: passthrough("footer"),
    DialogTitle: passthrough("title"),
    DialogDescription: passthrough("description"),
  };
});

// Imported after the mock (vi.mock is hoisted anyway, but the import
// order documents the dependency).
import { FollowingSelectDialog } from "@/components/following-select-dialog";

/** One fixture author card (the following-state suite's own shape). */
function author(ordinal: number): FollowedAuthor {
  return {
    profile: {
      author_id: `follow-${ordinal}`,
      nickname: `author ${ordinal}`,
      avatar_url: "",
      bio: "",
    },
    posts_url: `https://fixture.local/author/follow-${ordinal}`,
  };
}

/** The dialog opened on an account (J7 step 1 in flight). */
function opened(): FollowingSelectionState {
  return followingReducer(initialFollowingState(), {
    type: "dialog_opened",
    account_id: "acc-1",
    account_label: "demo account",
  });
}

beforeAll(async () => {
  // Importing @/i18n initializes the shared i18next singleton; the
  // copy assertions run against the shipped zh-CN resources.
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

/** Renders the dialog with the given state (no-op callbacks). */
function renderDialog(state: FollowingSelectionState): string {
  return renderToString(
    createElement(FollowingSelectDialog, {
      state,
      onToggle: () => undefined,
      onSearch: () => undefined,
      onLoadMore: () => undefined,
      onRetry: () => undefined,
      onCreate: () => undefined,
      onRelogin: () => undefined,
      onClose: () => undefined,
    }),
  );
}

describe("U11-A3: the two empty branches' split conditions", () => {
  it("a failed initial pull is the failure face (rate_limited — feedback #5's own scenario)", () => {
    let state = opened();
    state = followingReducer(state, { type: "page_failed", code: "rate_limited" });
    expect(showingLoadFailure(state)).toBe(true);
    expect(showingTrueEmpty(state)).toBe(false);
    expect(state.loadError).toBe("rate_limited");
    expect(state.authors).toHaveLength(0);
  });

  it("a genuinely empty list is the true-empty face (the pull succeeded)", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [],
      next_cursor: null,
    });
    expect(showingTrueEmpty(state)).toBe(true);
    expect(showingLoadFailure(state)).toBe(false);
    expect(state.loadError).toBeNull();
  });

  it("the sign_failure family lands on the same failure face (the honest copy's lane)", () => {
    let state = opened();
    state = followingReducer(state, { type: "page_failed", code: "sign_failure" });
    expect(showingLoadFailure(state)).toBe(true);
    expect(state.loadError).toBe("sign_failure");
  });

  it("the network family lands on the failure face too (unreachable ≠ empty)", () => {
    let state = opened();
    state = followingReducer(state, { type: "page_failed", code: "network" });
    expect(showingLoadFailure(state)).toBe(true);
  });
});

describe("U11-A3: the dialog's search-visibility contract (SSR render)", () => {
  it("renders the closed dialog to no content", () => {
    const html = renderDialog(initialFollowingState());
    expect(html).toBe("");
  });

  it("a failed initial pull renders the error card's retry entry and hides the search affordance", () => {
    let state = opened();
    state = followingReducer(state, { type: "page_failed", code: "rate_limited" });
    const html = renderDialog(state);
    // The error card: the failure's own data hook + the retry entry.
    expect(html).toContain('data-following-error="rate_limited"');
    expect(html).toContain('data-following-retry="true"');
    // The honest risk-control copy rides the card (the locale's own
    // wording — asserted by reference, not literal).
    expect(html).toContain(zhCN.errors.rate_limited);
    // The search affordance is HIDDEN in the failure state (feedback
    // #5: the misleading hand-type hint over a dead pull).
    expect(html).not.toContain("data-following-search");
    expect(html).not.toContain(zhCN.accounts.following.search_placeholder);
    // The grid's failed placeholder occupies the body (no misleading
    // "no authors" copy either).
    expect(html).toContain("data-following-failed-body");
    expect(html).not.toContain(zhCN.accounts.following.empty);
    // The retry entry's label is the locale's own retry copy.
    expect(html).toContain(zhCN.accounts.following.retry);
  });

  it("the sign_failure failure renders the sign family's honest copy (same card, its own code)", () => {
    let state = opened();
    state = followingReducer(state, { type: "page_failed", code: "sign_failure" });
    const html = renderDialog(state);
    expect(html).toContain('data-following-error="sign_failure"');
    expect(html).toContain(zhCN.errors.sign_failure);
    expect(html).toContain('data-following-retry="true"');
    expect(html).not.toContain("data-following-search");
  });

  it("the network failure renders the unreachable copy (the family's other branch)", () => {
    let state = opened();
    state = followingReducer(state, { type: "page_failed", code: "network" });
    const html = renderDialog(state);
    expect(html).toContain('data-following-error="network"');
    expect(html).toContain(zhCN.errors.network);
    expect(html).toContain('data-following-retry="true"');
    expect(html).not.toContain("data-following-search");
  });

  it("a genuinely empty list keeps the search box (the honest affordance on a proven-empty pull)", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [],
      next_cursor: null,
    });
    const html = renderDialog(state);
    expect(html).toContain("data-following-search");
    expect(html).toContain(zhCN.accounts.following.search_placeholder);
    // The true-empty copy shows (not the error card).
    expect(html).toContain("data-following-empty");
    expect(html).toContain(zhCN.accounts.following.empty);
    expect(html).not.toContain("data-following-error");
    expect(html).not.toContain("data-following-retry");
  });

  it("loaded pages keep the search box and the grid (the working state's regression)", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0)],
      next_cursor: null,
    });
    const html = renderDialog(state);
    expect(html).toContain("data-following-search");
    expect(html).toContain("data-following-author");
    expect(html).not.toContain("data-following-error");
    expect(html).not.toContain("data-following-retry");
  });

  it("a mid-walk failure over loaded pages keeps the search and the inline error family (the existing semantics)", () => {
    let state = opened();
    state = followingReducer(state, {
      type: "page_loaded",
      authors: [author(0)],
      next_cursor: "page-2",
    });
    state = followingReducer(state, { type: "page_failed", code: "network" });
    const html = renderDialog(state);
    // The search stays (pages are loaded — the filter is honest),
    // and the failure lands in the inline retryable family (the
    // grid's own error paragraph + the load-more button — the
    // pre-existing semantics, unchanged by T U.11; the error card
    // owns only the initial-pull failure).
    expect(html).toContain("data-following-search");
    expect(html).toContain('data-following-error="network"');
    expect(html).toContain('data-following-load-more="true"');
    expect(html).not.toContain('data-following-retry="true"');
    expect(html).not.toContain("data-following-failed-body");
  });
});
