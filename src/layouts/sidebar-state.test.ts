import { describe, expect, it } from "vitest";

import {
  COMPACT_MAX_WIDTH_PX,
  resolveSidebarState,
} from "@/layouts/sidebar-state";

// The rail collapse decision (M6 T6.5 A1): table-driven over the three
// presets × the compact breakpoint × the user toggle. The width token
// itself is CSS's job (html[data-sidebar] overrides --sidebar-w); this
// module only decides the state the attribute carries.

describe("resolveSidebarState: the compact breakpoint", () => {
  it("the breakpoint constant is the 900px line (multiplatform.md §2)", () => {
    expect(COMPACT_MAX_WIDTH_PX).toBe(899);
  });

  const cases = [
    { preset: "warm", compact: true, user: false, collapsed: true, canToggle: false },
    { preset: "night", compact: true, user: false, collapsed: true, canToggle: false },
    { preset: "stream", compact: true, user: true, collapsed: true, canToggle: false },
  ] as const;
  for (const c of cases) {
    it(`${c.preset} under 900px collapses to the icon rail, toggle aside`, () => {
      expect(resolveSidebarState(c.preset, c.compact, c.user)).toEqual({
        collapsed: c.collapsed,
        canToggle: c.canToggle,
      });
    });
  }
});

describe("resolveSidebarState: standard+ widths", () => {
  const cases = [
    { preset: "warm", user: false, collapsed: false, canToggle: false },
    { preset: "warm", user: true, collapsed: false, canToggle: false },
    { preset: "stream", user: true, collapsed: false, canToggle: false },
    { preset: "night", user: false, collapsed: false, canToggle: true },
    { preset: "night", user: true, collapsed: true, canToggle: true },
  ] as const;
  for (const c of cases) {
    it(`${c.preset} (userCollapsed=${c.user}) → collapsed=${c.collapsed}, canToggle=${c.canToggle}`, () => {
      expect(resolveSidebarState(c.preset, false, c.user)).toEqual({
        collapsed: c.collapsed,
        canToggle: c.canToggle,
      });
    });
  }
});