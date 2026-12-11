import { describe, expect, it } from "vitest";

import { UNAVAILABLE_STATUS, type ActivationStatus } from "@/lib/activation";
import {
  activationReducer,
  canSubmit,
  INITIAL_ACTIVATION_PANEL,
  isLoading,
  offersForm,
  type ActivationPanelEvent,
  type ActivationPanelState,
} from "@/lib/activation-state";

// T 4.6 / FR-SH-09: the activation panel's state machine, table-tested.
// Every row is one event applied to one state and pinned to the whole
// resulting state — the panel is a thin shell over exactly these
// transitions.

const deviceCode = "5a5a5a5a-5a5a5a5a-5a5a5a5a-5a5a5a5a";

const unactivated: ActivationStatus = {
  state: "unactivated",
  deviceCode,
  activatedAt: null,
  expiresAt: null,
  buildScope: "preview",
  codeScope: null,
};

const activated: ActivationStatus = {
  state: "activated",
  deviceCode,
  activatedAt: 1_700_000_000,
  expiresAt: null,
  buildScope: "preview",
  codeScope: "beta",
};

const loaded: ActivationPanelState = { ...INITIAL_ACTIVATION_PANEL, status: unactivated };
const typing: ActivationPanelState = { ...loaded, draft: " LUMI1.code " };
const submitting: ActivationPanelState = { ...typing, busy: true };

function run(state: ActivationPanelState, ...events: ActivationPanelEvent[]): ActivationPanelState {
  return events.reduce(activationReducer, state);
}

describe("the activation panel machine: reading the status", () => {
  it("starts unloaded and offers nothing", () => {
    expect(isLoading(INITIAL_ACTIVATION_PANEL)).toBe(true);
    expect(offersForm(INITIAL_ACTIVATION_PANEL)).toBe(false);
    expect(canSubmit(INITIAL_ACTIVATION_PANEL)).toBe(false);
  });

  it("an unactivated snapshot offers the form and shows the device code", () => {
    const state = run(INITIAL_ACTIVATION_PANEL, { type: "loaded", status: unactivated });
    expect(state.status).toEqual(unactivated);
    expect(isLoading(state)).toBe(false);
    expect(offersForm(state)).toBe(true);
    expect(canSubmit(state)).toBe(false);
  });

  it("an activated snapshot hides the form", () => {
    const state = run(INITIAL_ACTIVATION_PANEL, { type: "loaded", status: activated });
    expect(offersForm(state)).toBe(false);
  });

  it.each([
    ["unavailable", UNAVAILABLE_STATUS],
    [
      "fingerprint_unavailable",
      { ...unactivated, state: "fingerprint_unavailable" as const, deviceCode: null },
    ],
  ] as const)("a %s snapshot offers no form — no code could be checked", (_label, status) => {
    const state = run(INITIAL_ACTIVATION_PANEL, { type: "loaded", status });
    expect(offersForm(state)).toBe(false);
  });

  it.each(["expired", "device_mismatch", "invalid"] as const)(
    "a %s snapshot keeps the form open — the user can activate again",
    (view) => {
      const state = run(INITIAL_ACTIVATION_PANEL, {
        type: "loaded",
        status: { ...unactivated, state: view },
      });
      expect(offersForm(state)).toBe(true);
    },
  );
});

describe("the activation panel machine: typing", () => {
  it("the draft is editable and clears the previous failure", () => {
    const refused = run(loaded, { type: "submit" });
    expect(refused.error).toBe("required");
    const typed = run(refused, { type: "draft", value: "LUMI1.x" });
    expect(typed.draft).toBe("LUMI1.x");
    expect(typed.error).toBeNull();
    expect(canSubmit(typed)).toBe(true);
  });

  it("a blank draft (whitespace only) cannot be submitted", () => {
    const blank = run(loaded, { type: "draft", value: "   " });
    expect(canSubmit(blank)).toBe(false);
    expect(run(blank, { type: "submit" }).error).toBe("required");
  });

  it("an identical draft event returns the same state object", () => {
    expect(run(typing, { type: "draft", value: typing.draft })).toBe(typing);
  });
});

describe("the activation panel machine: submitting", () => {
  it("an empty submit is refused locally and never becomes busy", () => {
    const state = run(loaded, { type: "submit" });
    expect(state).toEqual({ ...loaded, error: "required", justActivated: false });
    expect(state.busy).toBe(false);
  });

  it("a valid submit goes busy and clears the failure", () => {
    const state = run({ ...typing, error: "required" }, { type: "submit" });
    expect(state).toEqual({ ...typing, busy: true, error: null, justActivated: false });
    expect(canSubmit(state)).toBe(false);
  });

  it("a submit while busy, or without a usable snapshot, is ignored", () => {
    expect(run(submitting, { type: "submit" })).toBe(submitting);
    expect(run(INITIAL_ACTIVATION_PANEL, { type: "submit" })).toBe(INITIAL_ACTIVATION_PANEL);
  });

  it("an accepted submission lands on the activated snapshot and confirms once", () => {
    const state = run(submitting, { type: "accepted", status: activated });
    expect(state).toEqual({
      status: activated,
      draft: "",
      busy: false,
      error: null,
      errorScope: null,
      justActivated: true,
    });
    expect(offersForm(state)).toBe(false);
  });

  it.each([
    "activation_invalid_code",
    "activation_bad_signature",
    "activation_device_mismatch",
    "activation_expired",
    "activation_storage_unavailable",
    "activation_fingerprint_unavailable",
    "activation_unavailable",
    "unknown",
  ] as const)("a refused submission (%s) keeps its own reason and the draft", (code) => {
    const state = run(submitting, { type: "refused", code });
    expect(state).toEqual({
      ...typing,
      busy: false,
      error: code,
      justActivated: false,
    });
    expect(state.status).toEqual(unactivated);
    expect(canSubmit(state)).toBe(true);
  });

  it("an unexpected failure reads as the generic failure and keeps the status", () => {
    const state = run(submitting, { type: "failed" });
    expect(state.busy).toBe(false);
    expect(state.error).toBe("unknown");
    expect(state.status).toEqual(unactivated);
  });

  it("the success confirmation clears as soon as the user types again", () => {
    const done = run(submitting, { type: "accepted", status: activated });
    expect(done.justActivated).toBe(true);
    expect(run(done, { type: "draft", value: "x" }).justActivated).toBe(false);
  });
});
