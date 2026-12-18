import { createElement, Fragment } from "react";
import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";

import zhCN from "@/locales/zh-CN.json";

import { BrandLogo } from "@/components/app/brand-logo";

// T6.4 A2 component scenarios (M6 visual renaissance), under the repo's SSR
// smoke pattern (renderToString — no jsdom in this environment, the
// AppCombobox precedent). The contract pinned here is design/spec/icons.md
// §3–§4: the approved "firefly jar" mark inlined with currentColor reachability,
// per-instance unique mask ids (useId), and the em-based size ladder. The
// sidebar wiring itself belongs to T6.5 and is deliberately not tested here.

/** Renders one mark with the given props. */
function renderLogo(props: Record<string, unknown> = {}): string {
  return renderToString(createElement(BrandLogo, props));
}

/** Every <mask id="…"> definition id in the markup, in order. */
function maskIds(html: string): string[] {
  return [...html.matchAll(/<mask id="([^"]+)"/g)].map((m) => m[1]);
}

/** Every mask="url(#…)" reference in the markup, in order. */
function maskRefs(html: string): string[] {
  return [...html.matchAll(/mask="url\(#([^)]+)\)"/g)].map((m) => m[1]);
}

describe("T6.4 A2: the inline mark (currentColor reachable)", () => {
  it("renders an inline svg, never an <img>, with the painted surface on currentColor", () => {
    const html = renderLogo();
    expect(html).toContain("<svg");
    expect(html).not.toContain("<img");
    expect(html).toContain('viewBox="0 0 128 128"');
    // The one painted surface inherits the CSS color (icons.md §4).
    expect(html).toContain('fill="currentColor"');
    // No hardcoded brand color and no gradient on the in-app mark: the
    // full-color master is the desktop/tray face, not this primitive.
    expect(html).not.toContain("#fffdf8");
    expect(html).not.toContain("#f87716");
    expect(html).not.toContain("linearGradient");
  });

  it("carries the master jar geometry verbatim (lid, neck, body, three fireflies)", () => {
    const html = renderLogo();
    // marks/lumi-jar-mark.svg shape table — the inline asset must not drift.
    expect(html).toContain('x="46" y="27" width="36" height="11" rx="4"');
    expect(html).toContain('x="50" y="38" width="28" height="8"');
    expect(html).toContain('x="40" y="45" width="48" height="56" rx="13"');
    expect(html).toContain('cx="56" cy="65" r="5"');
    expect(html).toContain('cx="73" cy="79" r="4.5"');
    expect(html).toContain('cx="59" cy="89" r="3.5"');
    // Mask internals are luminance values (black/white), not brand colors.
    expect(html).toContain('<mask id="');
  });

  it("is decorative by default and squeezes safely (shrink-0 + min-width 1em)", () => {
    const html = renderLogo();
    expect(html).toContain('aria-hidden="true"');
    expect(html).toContain("shrink-0");
    expect(html).toContain("min-w-[1em]");
  });
});

describe("T6.4 A2: the size ladder (sm/md/lg, em-based)", () => {
  it("maps each semantic size to its em class and defaults to md", () => {
    expect(renderLogo({ size: "sm" })).toContain("size-[1em]");
    expect(renderLogo({ size: "md" })).toContain("size-[1.125em]");
    expect(renderLogo({ size: "lg" })).toContain("size-[1.25em]");
    expect(renderLogo()).toContain("size-[1.125em]");
  });

  it("merges caller className without dropping the size or the squeeze guard", () => {
    const html = renderLogo({ size: "lg", className: "text-primary" });
    expect(html).toContain("size-[1.25em]");
    expect(html).toContain("text-primary");
    expect(html).toContain("shrink-0");
  });
});

describe("T6.4 A2: multi-instance mask id uniqueness (useId)", () => {
  it("three marks in one document own three distinct masks, each wired to itself", () => {
    const html = renderToString(
      createElement(
        Fragment,
        null,
        createElement(BrandLogo, { size: "sm" }),
        createElement(BrandLogo, { size: "md" }),
        createElement(BrandLogo, { size: "lg" }),
      ),
    );
    const ids = maskIds(html);
    const refs = maskRefs(html);
    expect(ids).toHaveLength(3);
    expect(new Set(ids).size).toBe(3);
    // Every painted rect references a mask defined in the same document,
    // positionally its own (no cross-instance wiring).
    expect(refs).toHaveLength(3);
    expect(refs).toEqual(ids);
    // No fixed legacy id survives anywhere.
    expect(html).not.toContain("ljm-holes");
  });
});

describe("T6.4 A2: hostile caller props", () => {
  it("caller id/aria overrides never hijack the mask wiring", () => {
    // The override label rides a locale resource (the AppCombobox test
    // precedent): the i18n gate forbids hardcoded visible-prop literals,
    // and this scenario only pins propagation, not the value itself.
    const html = renderLogo({
      id: "caller-id",
      className: "text-destructive",
      "aria-hidden": false,
      role: "img",
      "aria-label": zhCN.app.title,
    });
    // The caller's overrides land…
    expect(html).toContain('id="caller-id"');
    expect(html).toContain('aria-hidden="false"');
    expect(html).toContain('role="img"');
    const labelAttr = "aria-label=" + JSON.stringify(zhCN.app.title);
    expect(html).toContain(labelAttr);
    expect(html).toContain("text-destructive");
    // …but the mask keeps its own generated id, distinct from the caller's.
    const ids = maskIds(html);
    expect(ids).toHaveLength(1);
    expect(ids[0]).not.toBe("caller-id");
    expect(maskRefs(html)).toEqual(ids);
  });

  it("two marks sharing one caller id still own distinct masks", () => {
    const html = renderToString(
      createElement(
        Fragment,
        null,
        createElement(BrandLogo, { id: "same-id" }),
        createElement(BrandLogo, { id: "same-id" }),
      ),
    );
    const ids = maskIds(html);
    expect(ids).toHaveLength(2);
    expect(new Set(ids).size).toBe(2);
    expect(maskRefs(html)).toEqual(ids);
  });
});
