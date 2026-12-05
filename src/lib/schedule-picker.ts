/**
 * The schedule picker's state machine (T 3.8, J5 steps 1–2a/2b and the
 * FR-SC-07 edit dialog — L3-testable core): the pure logic behind both
 * schedule-mode surfaces — the J2 batch card's "scheduled incremental" expansion and
 * the schedules page's edit dialog. One form, two mounts.
 *
 * The picker owns J5's step-1 mode cards (fixed interval / idle hours) and
 * step-2's parameter row: the preset cards (single-select) plus the custom
 * input, with TSK-01's floor as the UI half of the double restriction
 * (a below-1h custom value blocks the save and carries the reason —
 * the model layer's `validate_interval` is the other half, and the
 * backend command maps its rejection to the same readable code).
 *
 * Pure by design (the phase's test strategy): the fixture matrices in
 * `src/lib/schedule-picker.test.ts` drive the mode/preset/custom
 * transitions headless; both mounts stay thin wiring shells.
 */

// ---------------------------------------------------------------------------
// The presets
// ---------------------------------------------------------------------------

/** TSK-01's floor: the smallest legal interval (UI half of the double restriction). */
export const MIN_INTERVAL_SECS = 3600;

/**
 * The interval presets (J5 step 2a: every 1h/6h/12h/24h). The 24h card is
 * the default selection (the conservative resource stance — the minimal-resource
 * stance; ASSUMPTION, documented in the delivery report: J5 names no
 * default and the FR-SC-02 story itself is the every-24h backup).
 */
export const INTERVAL_PRESETS = [3600, 6 * 3600, 12 * 3600, 24 * 3600] as const;

/**
 * The idle presets (J5 step 2b: min gap, default 4h) — the min-gap
 * spacing between idle fires. The 4h card is the default (the spec's
 * own `min_gap` default of 4h).
 */
export const IDLE_PRESETS = [4 * 3600, 8 * 3600, 12 * 3600, 24 * 3600] as const;

/** The picker's default preset for a mode (its first... no — the spec defaults). */
export function defaultPreset(mode: "interval" | "idle"): number {
  return mode === "interval" ? 24 * 3600 : 4 * 3600;
}

/** The presets a mode renders. */
export function pickerPresets(mode: "interval" | "idle"): readonly number[] {
  return mode === "interval" ? INTERVAL_PRESETS : IDLE_PRESETS;
}

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** The picker's shape: one mode card selected, one parameter source. */
export interface SchedulePickerState {
  /** J5 step 1's mode cards: fixed interval (`interval`) or idle hours (`idle`). */
  mode: "interval" | "idle";
  /**
   * The selected preset's seconds; `null` when the custom input is the
   * parameter's source (typing moves the selection off the cards).
   */
  preset: number | null;
  /** The custom input's raw text ("" = untouched — no custom value yet). */
  customHours: string;
}

/** The initial state: the interval card with its default preset. */
export function initialPickerState(mode: "interval" | "idle" = "interval"): SchedulePickerState {
  return { mode, preset: defaultPreset(mode), customHours: "" };
}

/**
 * The state an existing trigger seeds (the edit dialog's mount): the
 * kind card selected, the preset card picked when the value matches
 * one, else the custom input carrying the value (as hours).
 */
export function pickerStateOfTrigger(trigger: {
  kind: "interval" | "idle";
  secs: number;
}): SchedulePickerState {
  const presets = pickerPresets(trigger.kind);
  if (presets.includes(trigger.secs)) {
    return { mode: trigger.kind, preset: trigger.secs, customHours: "" };
  }
  return {
    mode: trigger.kind,
    preset: null,
    customHours: String(trigger.secs / 3600),
  };
}

// ---------------------------------------------------------------------------
// The events
// ---------------------------------------------------------------------------

/** One picker event — everything both mounts dispatch. */
export type SchedulePickerEvent =
  /** A mode card was clicked (J5 step 1): resets the parameter to that mode's default preset. */
  | { type: "mode-selected"; mode: "interval" | "idle" }
  /** A preset card was clicked (J5 step 2): the single selection moves, the custom input clears. */
  | { type: "preset-selected"; secs: number }
  /** The custom input changed: the selection leaves the cards (null preset), the text rides. */
  | { type: "custom-input"; value: string };

/** Applies one event to the picker state (pure). */
export function schedulePickerReducer(
  state: SchedulePickerState,
  event: SchedulePickerEvent,
): SchedulePickerState {
  switch (event.type) {
    case "mode-selected":
      if (state.mode === event.mode) return state;
      // The mode switch resets the parameter: the new mode's default
      // preset (switching interval → idle carries no value between the
      // two semantics — interval and min_gap are different clocks).
      return initialPickerState(event.mode);
    case "preset-selected":
      if (state.preset === event.secs) return state;
      return { ...state, preset: event.secs, customHours: "" };
    case "custom-input":
      if (state.customHours === event.value && state.preset === null) return state;
      return { ...state, preset: null, customHours: event.value };
  }
}

// ---------------------------------------------------------------------------
// The validation + resolution
// ---------------------------------------------------------------------------

/** Why the picker's value is not saveable. */
export type PickerInvalid = "not-a-number" | "below-min";

/** Parses the custom input's hours; `null` when empty or not a number. */
function parseCustomHours(text: string): number | null {
  const trimmed = text.trim();
  if (trimmed === "") return null;
  const hours = Number(trimmed);
  if (!Number.isFinite(hours)) return null;
  return hours;
}

/**
 * The picker's invalid reason, or null while saveable: the preset path
 * is always valid (the cards carry legal values); the custom path
 * rejects a non-numeric input and TSK-01's below-1h floor — the reason
 * the save button disables against (FR-SC-02-A2's UI half).
 */
export function pickerInvalid(state: SchedulePickerState): PickerInvalid | null {
  if (state.preset !== null) return null;
  const hours = parseCustomHours(state.customHours);
  if (hours === null) return "not-a-number";
  if (hours * 3600 < MIN_INTERVAL_SECS) return "below-min";
  return null;
}

/**
 * The picker's resolved trigger (the save payload), or null while
 * invalid. The secs value is the preset's or the custom input's,
 * rounded to whole seconds.
 */
export function pickerTrigger(
  state: SchedulePickerState,
): { kind: "interval" | "idle"; secs: number } | null {
  if (state.preset !== null) {
    return { kind: state.mode, secs: state.preset };
  }
  const hours = parseCustomHours(state.customHours);
  if (hours === null) return null;
  const secs = Math.round(hours * 3600);
  if (secs < MIN_INTERVAL_SECS) return null;
  return { kind: state.mode, secs };
}
