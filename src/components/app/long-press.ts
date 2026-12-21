/**
 * The long-press gesture state machine (Phase 6 T 6.1, FR-MD-01 A3 —
 * the touch variant of PB-4's hover action layer): on a touch-first
 * pointer (hover:none + pointer:coarse), a press held ≥500ms without
 * significant movement engages the card's more-menu (the organize
 * actions); a tap, a scroll, or a cancel never does. Mount discipline
 * is unchanged — the layer exists in the DOM only while engaged and
 * unmounts on dismissal (browse-layout's cardActionsVisible family).
 *
 * Pure and table-tested beside this module; LibraryCard / LibraryRow
 * own only the pointer-event wiring (the repo's state-machine /
 * thin-wiring split). The thresholds are the tokens (the CSS side
 * carries the same family as custom properties; time constants live
 * here — the single source the wiring reads).
 */

import { cardActionsVisible } from "@/components/app/browse-layout";

/** The hold time that engages the more-menu. */
export const LONG_PRESS_MS = 500;

/** Movement beyond this during a press reads as a scroll, not a hold. */
export const LONG_PRESS_MOVE_TOLERANCE_PX = 8;

/**
 * The pointer-capability query the cards consult: a touch-first device
 * (no hover, coarse pointer) arms the long-press lane and never mounts
 * the hover layer. A hover-capable device (desktop, touch-laptop with
 * a mouse attached) keeps the hover layer and never arms long-press —
 * the two affordances are mutually exclusive by input capability, not
 * by UA sniffing.
 */
export const TOUCH_POINTER_QUERY = "(hover: none) and (pointer: coarse)";

/** The gesture's phases. */
export type PressPhase = "idle" | "pressing" | "engaged";

/** One gesture input, already reduced to the facts the machine needs. */
export type PressEvent =
  | { type: "down" }
  | { type: "move"; movedPx: number }
  | { type: "up" }
  | { type: "cancel" }
  | { type: "timer" };

/**
 * Advance the gesture one event. Pure:
 * - idle + down → pressing (the hold starts);
 * - pressing + timer (the 500ms mark) → engaged (mount the menu);
 * - pressing + move beyond tolerance → idle (it's a scroll — the
 *   browser's pointercancel will land too, but the decision is made);
 *   a move within tolerance stays pressing (finger jitter is not a
 *   scroll);
 * - pressing + up → idle (a tap — the open-details overlay's event);
 * - engaged + move beyond tolerance → idle (scrolling dismisses the
 *   open menu); engaged + up stays engaged so the tap on a menu action
 *   still lands;
 * - any phase + down → pressing (a fresh press begins; the wiring
 *   filters downs that land on the open menu's own buttons, and the
 *   engaged-dismissal document listener resets on outside downs).
 */
export function nextPressPhase(
  phase: PressPhase,
  event: PressEvent,
): PressPhase {
  if (event.type === "down") return "pressing";
  switch (phase) {
    case "idle":
      return "idle";
    case "pressing":
      if (event.type === "timer") return "engaged";
      if (event.type === "move") {
        return event.movedPx > LONG_PRESS_MOVE_TOLERANCE_PX ? "idle" : "pressing";
      }
      return "idle"; // up or cancel
    case "engaged":
      if (event.type === "move" && event.movedPx > LONG_PRESS_MOVE_TOLERANCE_PX) return "idle";
      if (event.type === "cancel") return "idle";
      return "engaged"; // up (a menu tap) and small moves keep it open
  }
}

/** True when the phase mounts the touch more-menu. */
export function pressEngaged(phase: PressPhase): boolean {
  return phase === "engaged";
}

/**
 * The touch lane's own mount decision (the PB-4 family's third input):
 * the organize actions render in the touch more-menu while the press
 * is engaged and never in the multi-select mode (the whole card is the
 * selection toggle there — the same exclusion cardActionsVisible owns).
 */
export function touchActionsVisible(engaged: boolean, selecting: boolean): boolean {
  return engaged && !selecting;
}

/**
 * The card action layer's full mount decision (FR-MD-01-A3): the
 * desktop lane mounts through PB-4's hover/keyboard-focus inputs, the
 * touch lane through the long-press engagement — and a touch-first
 * pointer (hoverCapable=false) NEVER mounts through the hover inputs,
 * not even the compatibility mouseenter a tap fires, nor the tap-focus
 * that follows. A hover-capable pointer keeps the desktop truth table
 * byte-identical (cardActionsVisible's own contract, preserved by
 * construction: the disarm zeroes the same inputs that table reads).
 */
export function cardActionLayerMount(options: {
  hovered: boolean;
  focusWithin: boolean;
  selecting: boolean;
  pressEngaged: boolean;
  hoverCapable: boolean;
}): boolean {
  // The disarm zeroes the same inputs the desktop table reads, so a
  // hover-capable pointer keeps cardActionsVisible's contract by
  // construction (A3's regression half).
  const armedHovered = options.hoverCapable && options.hovered;
  const armedFocusWithin = options.hoverCapable && options.focusWithin;
  return (
    cardActionsVisible(armedHovered, armedFocusWithin, options.selecting) ||
    touchActionsVisible(options.pressEngaged, options.selecting)
  );
}
