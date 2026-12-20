import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { AmbientField } from "@/components/app/ambient-field";

// Night's ambient field (M6 T6.5 A2, PB-8): the SSR face is the static
// color-field div — no tone yet (the server snapshot is null), no
// backdrop-filter, decorative (aria-hidden). The tone arrival is the
// live pass (the cover-tone subscription).

describe("AmbientField SSR", () => {
  it("renders the decorative static field without a tone", () => {
    const html = renderToString(createElement(AmbientField));
    expect(html).toContain("ambient-field");
    expect(html).toContain('aria-hidden="true"');
    expect(html).not.toContain("--ambient-tone");
    expect(html).not.toContain("backdrop");
  });
});