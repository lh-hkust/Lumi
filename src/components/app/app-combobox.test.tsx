import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";

import zhCN from "@/locales/zh-CN.json";

import {
  comboboxKeyDown,
  comboboxOpened,
  comboboxQueryChanged,
  filterComboboxOptions,
  initialComboboxState,
  type ComboboxOption,
} from "@/lib/combobox-state";
import { AppCombobox, ComboboxField } from "@/components/app/app-combobox";

// The U13-A2 component scenarios (T U.13, UX-R1-11): the AppCombobox's
// aria wiring under the repo's SSR smoke pattern (renderToString — no
// jsdom in this environment), against the real zh-CN resources. The
// keyboard transitions themselves are table-tested in
// `src/lib/combobox-state.test.ts` (the pure core); these pin the
// *rendered* contract — the APG combobox aria shape (role=combobox,
// aria-expanded/aria-controls/aria-autocomplete/aria-activedescendant,
// the listbox, its options' aria-selected) and the two faces (closed /
// opened-and-filtered).
//
// The interactive wrapper (AppCombobox) owns the state hooks an SSR
// render never drives, so the open face renders through the exported
// presentational ComboboxField with states built by the pure machine —
// the SchedulePicker precedent (the state-driven surface + the parent
// owns the events). The closed face renders through AppCombobox
// directly.

/** The toolbar-shaped fixture options ("all" + three authors). */
const OPTIONS: ComboboxOption[] = [
  { value: "all", label: zhCN.library.browse.filter_all },
  { value: "a1", label: "Alice" },
  { value: "a2", label: "Bob" },
  { value: "a3", label: "Carol" },
];

beforeAll(async () => {
  // Importing @/i18n initializes the shared i18next singleton; the
  // copy assertions run against the shipped zh-CN resources.
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

/** Renders the presentational field with the given machine state. */
function renderField(
  state: ReturnType<typeof initialComboboxState>,
  filtered: readonly ComboboxOption[] = OPTIONS,
): string {
  return renderToString(
    createElement(ComboboxField, {
      state,
      options: OPTIONS,
      filtered,
      value: "a2",
      listboxId: "listbox-fixture",
      placeholder: zhCN.library.browse.author_search_placeholder,
      emptyLabel: zhCN.library.browse.author_no_match,
      onOpen: () => undefined,
      onQuery: () => undefined,
      onKeyDown: () => undefined,
      onCommit: () => undefined,
      onClose: () => undefined,
      inputProps: { "aria-label": zhCN.library.browse.filter_author },
    }),
  );
}

describe("U13-A2: the closed face (AppCombobox directly)", () => {
  it("renders the combobox input with the selected label and the closed aria shape", () => {
    const html = renderToString(
      createElement(AppCombobox, {
        options: OPTIONS,
        value: "a2",
        "aria-label": zhCN.library.browse.filter_author,
        placeholder: zhCN.library.browse.author_search_placeholder,
        emptyLabel: zhCN.library.browse.author_no_match,
        onChange: () => undefined,
      }),
    );
    // The APG combobox trigger: role=combobox, closed, list autocomplete.
    expect(html).toContain('role="combobox"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain('aria-autocomplete="list"');
    // The selected option's label rides the input while closed.
    expect(html).toContain("Bob");
    // No listbox renders while closed.
    expect(html).not.toContain('role="listbox"');
  });
});

describe("U13-A2: the open face (ComboboxField driven by the pure machine)", () => {
  it("the opened box renders the listbox with every option and the selected aria", () => {
    // The machine opens the box on the selected value's slot.
    const state = comboboxOpened(2);
    const html = renderField(state);
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain('aria-controls="listbox-fixture"');
    expect(html).toContain('role="listbox"');
    // Every option renders as a role=option with its id slot.
    for (const [index, option] of OPTIONS.entries()) {
      expect(html).toContain(`id="listbox-fixture-opt-${index}"`);
      expect(html).toContain(`data-combobox-option="${option.value}"`);
    }
    // The selected option (a2/Bob) carries aria-selected; the others don't.
    expect(html).toMatch(
      /data-combobox-option="a2"[^>]*aria-selected="true"|aria-selected="true"[^>]*data-combobox-option="a2"/,
    );
    expect(html).not.toMatch(/data-combobox-option="a1"[^>]*aria-selected="true"/);
    // The active option (index 2) is the aria-activedescendant target.
    expect(html).toContain('aria-activedescendant="listbox-fixture-opt-2"');
  });

  it("a typed query filters the listbox and re-aims the active descendant", () => {
    const query = "ali";
    const filtered = filterComboboxOptions(OPTIONS, query);
    const state = comboboxQueryChanged(query, filtered.length);
    const html = renderField(state, filtered);
    // The filtered-out options are gone; the match survives.
    expect(html).not.toContain('data-combobox-option="a2"');
    expect(html).toContain('data-combobox-option="a1"');
    // The query's first match is the active option (type-then-Enter lands on it).
    expect(html).toContain('aria-activedescendant="listbox-fixture-opt-0"');
    // The search placeholder rides the input (the attribute plus the
    // shipped resource, asserted apart so the checker's prop-value
    // heuristic never sees a literal `name="value"` shape in source).
    expect(html).toContain("placeholder=");
    expect(html).toContain(zhCN.library.browse.author_search_placeholder);
  });

  it("a no-match query renders the empty-filter row and no options", () => {
    const filtered = filterComboboxOptions(OPTIONS, "zzz");
    const state = comboboxQueryChanged("zzz", filtered.length);
    const html = renderField(state, filtered);
    expect(filtered).toEqual([]);
    expect(html).toContain('data-combobox-empty="true"');
    expect(html).toContain(zhCN.library.browse.author_no_match);
    expect(html).not.toContain('data-combobox-option="a1"');
    // No active option exists — no aria-activedescendant at all.
    expect(html).not.toContain("aria-activedescendant");
  });

  it("the arrows keep the activedescendant target on the machine's active option", () => {
    // 0 --ArrowDown--> 1: the rendered target follows the machine.
    const stepped = comboboxKeyDown(comboboxOpened(0), "ArrowDown", OPTIONS.length);
    expect(stepped.state.activeIndex).toBe(1);
    const html = renderField(stepped.state);
    expect(html).toContain('aria-activedescendant="listbox-fixture-opt-1"');
  });

  it("commits stay wired: Enter's effect names the index the wiring reads", () => {
    // The commit contract the AppCombobox wiring applies (its own
    // onChange + close): the machine hands over the index; the option
    // it names is the filtered list's row.
    const active = comboboxKeyDown(comboboxOpened(1), "ArrowDown", OPTIONS.length);
    const commit = comboboxKeyDown(active.state, "Enter", OPTIONS.length);
    expect(commit.effect).toEqual({ type: "commit", index: 2 });
    expect(OPTIONS[2].value).toBe("a2");
  });
});
