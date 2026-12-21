import { describe, expect, it } from "vitest";

import {
  LONG_PRESS_MS,
  LONG_PRESS_MOVE_TOLERANCE_PX,
  TOUCH_POINTER_QUERY,
  cardActionLayerMount,
  nextPressPhase,
  pressEngaged,
  touchActionsVisible,
  type PressEvent,
  type PressPhase,
} from "@/components/app/long-press";
import { cardActionsVisible } from "@/components/app/browse-layout";

// The long-press gesture machine and the card action layer's full mount
// decision (Phase 6 T 6.1, FR-MD-01-A3): pure tables. The desktop lane
// must stay byte-identical to PB-4's cardActionsVisible truth table; the
// touch lane mounts only through engagement and never mounts through
// the hover inputs, not even a tap's compatibility mouseenter.

describe("the gesture tokens", () => {
  it("the hold time and tolerance are the authored values", () => {
    expect(LONG_PRESS_MS).toBe(500);
    expect(LONG_PRESS_MOVE_TOLERANCE_PX).toBe(8);
  });
  it("the capability query is the touch-first lane", () => {
    expect(TOUCH_POINTER_QUERY).toBe("(hover: none) and (pointer: coarse)");
  });
});

describe("nextPressPhase (the gesture machine)", () => {
  const cases: { from: PressPhase; event: PressEvent; to: PressPhase; why: string }[] = [
    { from: "idle", event: { type: "down" }, to: "pressing", why: "a touch press starts the hold" },
    { from: "pressing", event: { type: "timer" }, to: "engaged", why: "the 500ms mark engages the menu" },
    { from: "pressing", event: { type: "up" }, to: "idle", why: "a tap is the open-details event" },
    { from: "pressing", event: { type: "cancel" }, to: "idle", why: "the browser took the scroll" },
    { from: "pressing", event: { type: "move", movedPx: 3 }, to: "pressing", why: "finger jitter is not a scroll" },
    { from: "pressing", event: { type: "move", movedPx: 30 }, to: "idle", why: "a real move reads as scrolling" },
    { from: "engaged", event: { type: "up" }, to: "engaged", why: "the tap on a menu action must land" },
    { from: "engaged", event: { type: "move", movedPx: 3 }, to: "engaged", why: "small moves keep the menu open" },
    { from: "engaged", event: { type: "move", movedPx: 30 }, to: "idle", why: "scrolling dismisses the menu" },
    { from: "engaged", event: { type: "cancel" }, to: "idle", why: "pointercancel dismisses too" },
    { from: "idle", event: { type: "timer" }, to: "idle", why: "a stray timer with no press does nothing" },
    { from: "idle", event: { type: "up" }, to: "idle", why: "a stray up does nothing" },
  ];
  for (const { from, event, to, why } of cases) {
    it(`${from} + ${event.type}${event.type === "move" ? `(${event.movedPx}px)` : ""} → ${to} (${why})`, () => {
      expect(nextPressPhase(from, event)).toBe(to);
    });
  }

  it("pressEngaged reports exactly the engaged phase", () => {
    expect(pressEngaged("engaged")).toBe(true);
    expect(pressEngaged("pressing")).toBe(false);
    expect(pressEngaged("idle")).toBe(false);
  });
});

describe("touchActionsVisible (the touch lane's mount rule)", () => {
  it("mounts only while engaged and never in the select mode", () => {
    expect(touchActionsVisible(true, false)).toBe(true);
    expect(touchActionsVisible(false, false)).toBe(false);
    expect(touchActionsVisible(true, true)).toBe(false);
    expect(touchActionsVisible(false, true)).toBe(false);
  });
});

describe("cardActionLayerMount (FR-MD-01-A3, the full decision)", () => {
  it("a hover-capable pointer keeps cardActionsVisible's exact truth table", () => {
    for (const hovered of [false, true]) {
      for (const focusWithin of [false, true]) {
        for (const selecting of [false, true]) {
          expect(
            cardActionLayerMount({
              hovered,
              focusWithin,
              selecting,
              pressEngaged: false,
              hoverCapable: true,
            }),
          ).toBe(cardActionsVisible(hovered, focusWithin, selecting));
        }
      }
    }
  });

  it("a touch-first pointer never mounts through hover or focus inputs (A3)", () => {
    for (const hovered of [false, true]) {
      for (const focusWithin of [false, true]) {
        for (const selecting of [false, true]) {
          // hovered includes the tap's compatibility mouseenter;
          // focusWithin includes the tap's focus.
          expect(
            cardActionLayerMount({
              hovered,
              focusWithin,
              selecting,
              pressEngaged: false,
              hoverCapable: false,
            }),
          ).toBe(false);
        }
      }
    }
  });

  it("a touch-first pointer mounts only through engagement, and never while selecting", () => {
    expect(
      cardActionLayerMount({
        hovered: false,
        focusWithin: false,
        selecting: false,
        pressEngaged: true,
        hoverCapable: false,
      }),
    ).toBe(true);
    expect(
      cardActionLayerMount({
        hovered: false,
        focusWithin: false,
        selecting: true,
        pressEngaged: true,
        hoverCapable: false,
      }),
    ).toBe(false);
  });

  it("a hover-capable pointer ignores the touch lane's engagement (no double affordance)", () => {
    // Desktop never arms the press wiring (pointerType mouse returns
    // early), so an impossible engaged+capable input still resolves by
    // the desktop table — the touch lane cannot leak into it.
    expect(
      cardActionLayerMount({
        hovered: false,
        focusWithin: false,
        selecting: false,
        pressEngaged: true,
        hoverCapable: true,
      }),
    ).toBe(true);
  });
});
