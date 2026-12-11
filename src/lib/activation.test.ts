import { describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";

import {
  ACTIVATION_ERROR_CODES,
  ACTIVATION_STATES,
  normalizeActivationStatus,
  UNAVAILABLE_STATUS,
} from "@/lib/activation";
import { ACTIVATION_PANEL_ERROR_KEYS, ACTIVATION_STATE_KEYS } from "@/lib/activation-state";
import { errorKey } from "@/lib/journey-copy";

// T 4.6 / FR-SH-09: the IPC boundary's hostile-input handling and the
// copy wiring. The activation snapshot crosses IPC as plain JSON, so the
// normalizer is what keeps a missing field, a wrong type, or an unknown
// state from reaching the panel as truth — the rule being: a payload the
// panel cannot read is "unavailable", never "activated".

const healthy = {
  state: "unactivated",
  deviceCode: "5a5a5a5a-5a5a5a5a-5a5a5a5a-5a5a5a5a",
  activatedAt: null,
  expiresAt: null,
  buildScope: "preview",
  codeScope: null,
};

describe("normalizeActivationStatus: healthy payloads", () => {
  it("passes a well-formed unactivated snapshot through", () => {
    expect(normalizeActivationStatus(healthy)).toEqual(healthy);
  });

  it("keeps the activated snapshot's timestamps", () => {
    const snapshot = normalizeActivationStatus({
      ...healthy,
      state: "activated",
      activatedAt: 1_700_000_000,
      expiresAt: 1_800_000_000,
    });
    expect(snapshot.state).toBe("activated");
    expect(snapshot.activatedAt).toBe(1_700_000_000);
    expect(snapshot.expiresAt).toBe(1_800_000_000);
  });

  it("accepts every state the Rust service serializes", () => {
    for (const state of ACTIVATION_STATES) {
      expect(normalizeActivationStatus({ ...healthy, state }).state).toBe(state);
    }
  });
});

describe("normalizeActivationStatus: hostile payloads", () => {
  it("a missing state is unavailable, never activated", () => {
    const withoutState: Record<string, unknown> = { ...healthy };
    delete withoutState.state;
    expect(normalizeActivationStatus(withoutState)).toEqual(UNAVAILABLE_STATUS);
  });

  it("an unknown state string is unavailable", () => {
    expect(normalizeActivationStatus({ ...healthy, state: "Activated" })).toEqual(
      UNAVAILABLE_STATUS,
    );
    expect(normalizeActivationStatus({ ...healthy, state: "activated " })).toEqual(
      UNAVAILABLE_STATUS,
    );
  });

  it("an unknown scope string degrades to null, never a made-up edition", () => {
    const snapshot = normalizeActivationStatus({
      ...healthy,
      state: "activated",
      buildScope: "Preview",
      codeScope: "gamma",
    });
    expect(snapshot.buildScope).toBeNull();
    expect(snapshot.codeScope).toBeNull();
  });

  it("non-objects are unavailable", () => {
    for (const hostile of [null, undefined, "activated", 1, true, [], ""]) {
      expect(normalizeActivationStatus(hostile)).toEqual(UNAVAILABLE_STATUS);
    }
  });

  it("wrong-typed fields degrade to null instead of crashing the panel", () => {
    const snapshot = normalizeActivationStatus({
      state: "activated",
      deviceCode: 42,
      activatedAt: "yesterday",
      expiresAt: Number.NaN,
      buildScope: "beta",
      codeScope: 7,
    });
    expect(snapshot).toEqual({
      state: "activated",
      deviceCode: null,
      activatedAt: null,
      expiresAt: null,
      buildScope: "beta",
      codeScope: null,
    });
  });
});

/** Reads one dotted key out of a locale document. */
function lookup(resource: unknown, key: string): unknown {
  return key
    .split(".")
    .reduce<unknown>(
      (node, part) => (node as Record<string, unknown> | undefined)?.[part],
      resource,
    );
}

describe("the activation copy wiring", () => {
  it("the gate's refusal code maps to its own sentence, not the network fallback", () => {
    expect(errorKey("activation_required")).toBe("errors.activation_required");
  });

  it("every backend refusal code has its own key in both locales", () => {
    const keys = Object.values(ACTIVATION_PANEL_ERROR_KEYS);
    expect(new Set(keys).size).toBe(keys.length);
    for (const code of ACTIVATION_ERROR_CODES) {
      expect(ACTIVATION_PANEL_ERROR_KEYS[code], code).toBe(`errors.${code}`);
    }
    for (const key of [...keys, ...Object.values(ACTIVATION_STATE_KEYS)]) {
      const zh = lookup(zhCN, key);
      const en = lookup(enUS, key);
      expect(typeof zh, `${key} in zh-CN`).toBe("string");
      expect(typeof en, `${key} in en-US`).toBe("string");
      expect((zh as string).length, `${key} in zh-CN`).toBeGreaterThan(0);
      expect((en as string).length, `${key} in en-US`).toBeGreaterThan(0);
    }
  });

  it("the refused codes never read as a bare failure or as each other", () => {
    const zhCopies = ACTIVATION_ERROR_CODES.map((code) => zhCN.errors[code]);
    expect(new Set(zhCopies).size).toBe(zhCopies.length);
    for (const copy of zhCopies) {
      // The error-copy spec bans the two no-information phrases
      // ("unknown error" / "something went wrong"); they are spelled as
      // escapes because the i18n gate forbids CJK literals in TS sources.
      expect(copy).not.toMatch(/\u672A\u77E5\u9519\u8BEF|\u51FA\u9519\u4E86/);
    }
  });
});
