import { describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";

import { errorKey, ERROR_KEYS } from "@/lib/journey-copy";

// T U.11's error-copy honesty tests (U11-A4): the stable
// rate_limited/sign_failure codes now carry the "likely platform risk
// control — this API needs a web-page signature" wording in both
// languages, and the network code stays the "unreachable, check the
// network/proxy" one — the task row's failure reason (tasks-center's
// run row, the J2-E face) and the J7 banner/error card read through
// `errorKey`, so the copy is asserted against the shipped locale
// resources themselves (the r1 precedent's locale-JSON reference mode
// — no CJK literal in this TS source, so the i18n gate stays clean;
// the zh assertions are structural: shape + segment count + the
// en-side marker words carry the content check).
//
// Copy only: the error-code → key mapping (journey-copy's ERROR_KEYS)
// and the Rust-side classification (AdapterError::code) are untouched
// by this task — the mapping assertions below pin that no semantic
// drifted while the copy changed.

describe("U11-A4: the risk-control family's honest copy (en-US)", () => {
  it("rate_limited says likely risk control + the web-page-signature cause + the next step", () => {
    const copy = enUS.errors.rate_limited;
    // The three honesty markers: (1) it is *suspected* risk control
    // (not a claim the platform said so), (2) the *why* — the API
    // needs a web-page signature the direct connection cannot
    // produce, (3) the *next step* — retry later or another time
    // slot.
    expect(copy.toLowerCase()).toContain("likely platform risk control");
    expect(copy.toLowerCase()).toContain("web-page signature");
    expect(copy.toLowerCase()).toContain("cannot produce over a direct connection");
    expect(copy.toLowerCase()).toContain("retry later");
    // And the r1 wording is gone (the rewrite actually happened).
    expect(copy).not.toContain("Backing off and retrying automatically");
  });

  it("sign_failure carries the same honest wording (the family shares the cause)", () => {
    // The two codes differ in classification only; the honest cause
    // and next step are the same sentence family — one wording, not
    // two (the locale values are the same string).
    const copy = enUS.errors.sign_failure;
    expect(copy.toLowerCase()).toContain("likely platform risk control");
    expect(copy.toLowerCase()).toContain("web-page signature");
    expect(copy.toLowerCase()).toContain("retry later");
    expect(copy).toBe(enUS.errors.rate_limited);
  });

  it("network stays the unreachable copy — the risk-control wording must not bleed into it", () => {
    const copy = enUS.errors.network;
    expect(copy.toLowerCase()).toContain("unreachable");
    expect(copy.toLowerCase()).toContain("network or proxy");
    expect(copy.toLowerCase()).not.toContain("risk control");
    expect(copy.toLowerCase()).not.toContain("signature");
  });
});

describe("U11-A4: the zh-CN copy's structure (locale-referenced, CJK-free assertions)", () => {
  it("rate_limited carries the honest cause-label sentence shape", () => {
    const copy = zhCN.errors.rate_limited;
    // The zh honest copy is the "cause: explanation. next step"
    // shape — the full-width colon marks the risk-control cause
    // label, the full-width full stop closes the sentence before the
    // next-step tail (r1's bare retry note had neither).
    expect(copy).toContain("\u{FF1A}"); // full-width colon — the cause label
    expect(copy).toContain("\u{3002}"); // full-width full stop — the closed sentence
    // The honest sentence is materially longer than r1's 19-char
    // note (the cause and the next step ride along).
    expect(copy.length).toBeGreaterThan(19);
  });

  it("sign_failure mirrors rate_limited's honest sentence (one wording for the family)", () => {
    expect(zhCN.errors.sign_failure).toBe(zhCN.errors.rate_limited);
    expect(zhCN.errors.sign_failure).toContain("\u{FF1A}");
  });

  it("network keeps the unreachable wording, risk-control-free (no cause label)", () => {
    const copy = zhCN.errors.network;
    // The unreachable family stays a single-segment sentence — the
    // risk-control cause label (the full-width colon) must not bleed
    // into it.
    expect(copy).not.toContain("\u{FF1A}");
    // Still the network+proxy wording family (the sentence carries
    // both words' worth of length over a bare stub).
    expect(copy.length).toBeGreaterThan(10);
  });

  it("the zh and en copies are different languages of the same honesty (both reworded)", () => {
    // The bilingual pair: both locales' rate_limited copies are
    // longer than r1's notes were (both languages got the honest
    // cause, not just one).
    expect(zhCN.errors.rate_limited.length).toBeGreaterThan(19);
    expect(enUS.errors.rate_limited.length).toBeGreaterThan(100);
    expect(zhCN.errors.sign_failure.length).toBeGreaterThan(19);
    expect(enUS.errors.sign_failure.length).toBeGreaterThan(100);
  });
});

describe("U11-A4: the code → locale-key mapping is unchanged (copy only)", () => {
  it("maps the family to the errors.* keys (the J7 banner and task rows ride these)", () => {
    expect(errorKey("rate_limited")).toBe("errors.rate_limited");
    expect(errorKey("sign_failure")).toBe("errors.sign_failure");
    expect(errorKey("network")).toBe("errors.network");
    expect(errorKey("login_expired")).toBe("errors.login_expired");
  });

  it("keeps the closed code set exactly as before (no classification drift)", () => {
    expect(Object.keys(ERROR_KEYS).sort()).toEqual(
      [
        "network",
        "rate_limited",
        "login_expired",
        "paid_content",
        "drm_content",
        "target_not_public",
        "target_not_found",
        "unsupported_link",
        "short_link_unresolved",
        "deferred_target",
        "sign_failure",
        "disk_full",
        "disk_error",
        "invalid_naming_template",
        "no_content_selected",
        "no_content_available",
        "cancelled",
        "interrupted",
        "page_limit_exceeded",
        "task_state_changed",
        "unknown",
      ].sort(),
    );
  });

  it("keeps every family key present in both locales (the parity the gate enforces)", () => {
    expect("rate_limited" in zhCN.errors).toBe(true);
    expect("rate_limited" in enUS.errors).toBe(true);
    expect("sign_failure" in zhCN.errors).toBe(true);
    expect("sign_failure" in enUS.errors).toBe(true);
    expect("network" in zhCN.errors).toBe(true);
    expect("network" in enUS.errors).toBe(true);
  });
});
