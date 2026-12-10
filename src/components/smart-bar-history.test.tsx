import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";

import zhCN from "@/locales/zh-CN.json";

import { SmartBarHistory } from "@/components/smart-bar-history";

// The U14-A2/A3 rendered contract (T U.14): the history dropdown's
// listbox under the repo's SSR smoke pattern (renderToString — no jsdom
// in this environment), against the real zh-CN resources. The open
// conditions and the keyboard selection are table-tested in
// `src/lib/paste-history-state.test.ts` (the pure machine); these pin
// the *rendered* shape — the APG listbox hanging under the bar's
// role=combobox input (its id is the input's aria-controls, its option
// ids the input's aria-activedescendant targets), the active entry's
// aria-selected/highlight, and the per-entry data hooks the L4
// walkthrough drives.

/** A three-entry recorded history, newest first (the dropdown's rows). */
const HISTORY = [
  { url: "https://v.douyin.com/newest/", at: 3 },
  { url: "https://v.douyin.com/middle/", at: 2 },
  { url: "https://v.douyin.com/oldest/", at: 1 },
];

/** Renders the dropdown list with the given active index. */
function renderList(activeIndex: number): string {
  return renderToString(
    createElement(SmartBarHistory, {
      history: HISTORY,
      activeIndex,
      listboxId: "history-fixture",
      ariaLabel: zhCN.library.bar.history_label,
      onCommit: () => undefined,
      onActiveChange: () => undefined,
    }),
  );
}

describe("U14: the history dropdown's rendered contract", () => {
  it("renders the listbox with one option per recorded URL", () => {
    const html = renderList(-1);
    expect(html).toContain('role="listbox"');
    expect(html).toContain('id="history-fixture"');
    expect(html).toContain('data-smart-bar-history="true"');
    // The accessible label rides the listbox (the only place the
    // history label can render from — the attribute wiring).
    expect(html).toContain(zhCN.library.bar.history_label);
    // Every entry renders as a role=option in its id slot, with its
    // URL as the row's text and data hook.
    for (const [index, entry] of HISTORY.entries()) {
      expect(html).toContain(`id="history-fixture-opt-${index}"`);
      expect(html).toContain(`data-smart-bar-history-url="${entry.url}"`);
      expect(html).toContain(entry.url);
    }
  });

  it("marks exactly the active entry aria-selected (the keyboard/hover highlight)", () => {
    const html = renderList(1);
    expect(html).toMatch(
      /data-smart-bar-history-url="https:\/\/v\.douyin\.com\/middle\/"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-smart-bar-history-url="https:\/\/v\.douyin\.com\/middle\/"/,
    );
    expect(html).not.toMatch(
      /data-smart-bar-history-url="https:\/\/v\.douyin\.com\/newest\/"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-smart-bar-history-url="https:\/\/v\.douyin\.com\/newest\/"/,
    );
    expect(html).not.toMatch(
      /data-smart-bar-history-url="https:\/\/v\.douyin\.com\/oldest\/"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-smart-bar-history-url="https:\/\/v\.douyin\.com\/oldest\/"/,
    );
  });

  it("no active entry renders no aria-selected option", () => {
    const html = renderList(-1);
    expect(html).not.toContain('aria-selected="true"');
  });
});
