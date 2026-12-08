import { describe, expect, it } from "vitest";

import {
  defaultPreset,
  IDLE_PRESETS,
  initialPickerState,
  INTERVAL_PRESETS,
  MIN_INTERVAL_SECS,
  pickerInvalid,
  pickerPresets,
  pickerStateOfTrigger,
  pickerTrigger,
  schedulePickerReducer,
} from "@/lib/schedule-picker";

// The L3 scenario suite for the schedule picker (T 3.8, J5 steps 1–2
// and FR-SC-07's edit dialog): the pure transitions behind both
// mounts — the mode cards, the preset single-select, the custom input, and
// TSK-01's floor as the UI half of the double restriction
// (FR-SC-02-A2: a below-1h custom value blocks the save and carries
// the reason).

describe("J5 step 1: the mode cards", () => {
  it("starts on the interval card with its default preset (24h, the conservative stance)", () => {
    const state = initialPickerState();
    expect(state.mode).toBe("interval");
    expect(state.preset).toBe(defaultPreset("interval"));
    expect(pickerTrigger(state)).toEqual({ kind: "interval", secs: 24 * 3600 });
  });

  it("switching to idle resets the parameter to the idle default (4h, the spec's own)", () => {
    let state = initialPickerState();
    state = schedulePickerReducer(state, { type: "mode-selected", mode: "idle" });
    expect(state).toEqual({ mode: "idle", preset: 4 * 3600, customHours: "" });
    expect(pickerTrigger(state)).toEqual({ kind: "idle", secs: 4 * 3600 });
  });

  it("switching back to interval re-defaults; a repeat select is a no-op", () => {
    const state = schedulePickerReducer(initialPickerState(), {
      type: "mode-selected",
      mode: "idle",
    });
    const once = schedulePickerReducer(state, { type: "mode-selected", mode: "interval" });
    expect(once.preset).toBe(24 * 3600);
    const again = schedulePickerReducer(once, { type: "mode-selected", mode: "interval" });
    expect(again).toBe(once);
  });
});

describe("J5 step 2: the presets and the custom input", () => {
  it("selects a preset card (single-select) and clears the custom input", () => {
    let state = initialPickerState();
    state = schedulePickerReducer(state, { type: "custom-input", value: "3" });
    state = schedulePickerReducer(state, { type: "preset-selected", secs: 6 * 3600 });
    expect(state.preset).toBe(6 * 3600);
    expect(state.customHours).toBe("");
    expect(pickerTrigger(state)).toEqual({ kind: "interval", secs: 6 * 3600 });
  });

  it("typing in the custom input moves the selection off the cards", () => {
    let state = initialPickerState();
    state = schedulePickerReducer(state, { type: "custom-input", value: "3" });
    expect(state.preset).toBeNull();
    expect(pickerTrigger(state)).toEqual({ kind: "interval", secs: 3 * 3600 });
    expect(pickerInvalid(state)).toBeNull();
  });

  it("the presets are the spec's own rows (1/6/12/24h interval, 4/8/12/24h idle)", () => {
    expect([...INTERVAL_PRESETS]).toEqual([3600, 6 * 3600, 12 * 3600, 24 * 3600]);
    expect([...IDLE_PRESETS]).toEqual([4 * 3600, 8 * 3600, 12 * 3600, 24 * 3600]);
    expect(pickerPresets("interval")).toBe(INTERVAL_PRESETS);
    expect(pickerPresets("idle")).toBe(IDLE_PRESETS);
  });
});

describe("TSK-01: the below-1h custom floor (FR-SC-02-A2's UI half)", () => {
  it("0.5h blocks the save and names the floor", () => {
    let state = initialPickerState();
    state = schedulePickerReducer(state, { type: "custom-input", value: "0.5" });
    expect(pickerInvalid(state)).toBe("below-min");
    expect(pickerTrigger(state)).toBeNull();
  });

  it("0.99h blocks; exactly 1h passes; 1.5h passes (fractional customs are legal)", () => {
    for (const hours of ["0", "0.99"]) {
      const state = schedulePickerReducer(initialPickerState(), {
        type: "custom-input",
        value: hours,
      });
      expect(pickerInvalid(state), `${hours}h must be below the floor`).toBe("below-min");
    }
    const one = schedulePickerReducer(initialPickerState(), { type: "custom-input", value: "1" });
    expect(pickerInvalid(one)).toBeNull();
    expect(pickerTrigger(one)).toEqual({ kind: "interval", secs: MIN_INTERVAL_SECS });
    const fractional = schedulePickerReducer(initialPickerState(), {
      type: "custom-input",
      value: "1.5",
    });
    expect(pickerTrigger(fractional)).toEqual({ kind: "interval", secs: 5400 });
  });

  it("garbage input is not-a-number (blocked, no floor reason); empty input blocks silently", () => {
    const garbage = schedulePickerReducer(initialPickerState(), {
      type: "custom-input",
      value: "abc",
    });
    expect(pickerInvalid(garbage)).toBe("not-a-number");
    expect(pickerTrigger(garbage)).toBeNull();
    const empty = schedulePickerReducer(initialPickerState(), { type: "custom-input", value: "" });
    expect(pickerTrigger(empty)).toBeNull();
    expect(pickerInvalid(empty)).toBe("not-a-number");
  });

  it("a preset card never trips the floor (the cards carry legal values)", () => {
    for (const secs of INTERVAL_PRESETS) {
      const state = schedulePickerReducer(initialPickerState(), { type: "preset-selected", secs });
      expect(pickerInvalid(state)).toBeNull();
    }
  });
});

describe("the edit dialog's seed (FR-SC-07)", () => {
  it("a preset-matching trigger selects the card", () => {
    const state = pickerStateOfTrigger({ kind: "interval", secs: 6 * 3600 });
    expect(state).toEqual({ mode: "interval", preset: 6 * 3600, customHours: "" });
  });

  it("a non-preset trigger seeds the custom input (as hours)", () => {
    const state = pickerStateOfTrigger({ kind: "idle", secs: 6 * 3600 });
    expect(state).toEqual({ mode: "idle", preset: null, customHours: "6" });
    expect(pickerTrigger(state)).toEqual({ kind: "idle", secs: 6 * 3600 });
  });

  it("a fractional non-preset trigger round-trips through the seed", () => {
    const state = pickerStateOfTrigger({ kind: "interval", secs: 5400 });
    expect(state.customHours).toBe("1.5");
    expect(pickerTrigger(state)).toEqual({ kind: "interval", secs: 5400 });
  });
});
