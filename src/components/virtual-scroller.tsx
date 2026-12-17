import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";

import {
  createHeightModel,
  offsetY,
  resizeHeightModel,
  setMeasuredHeight,
  totalHeight,
  visibleWindow,
  type HeightModel,
} from "@/lib/virtual-list";

/**
 * The imperative scroll anchor handle (TODO-B2-03 item 2).
 */
export interface ScrollAnchor {
  captureAnchor: (entryIndex: number) => void;
  restoreAnchor: (newEntryIndex: number) => void;
}

/**
 * The windowed list container (T 2.8's core, T 2.7's reuse — IA-03):
 * a scroll element, a spacer of the modeled total height, and
 * absolutely-positioned rows for the visible window only
 * (`visibleWindow` IS the mount set). Rows are measured through a
 * ResizeObserver — a measured height shifts only the offsets after
 * it. Scroll updates run rAF-throttled and re-render the window
 * wrappers; the row contents themselves are memoized components, so
 * scrolling moves rows without re-rendering them (partial updates:
 * positions move, contents stay memoized).
 *
 * Extracted from `library-browser.tsx` when the task center needed the
 * same scroller (T 2.7): one implementation, two consumers. The
 * `scrollAttribute` prop names the data attribute the consumer's
 * probes target (`data-browse-scroll` for the library, a tasks-side
 * attribute for the task center).
 */
export function VirtualScroller({
  resetKey,
  rowCount,
  estimatedRowHeight,
  overscan,
  renderRow,
  onViewportWidth,
  footer,
  scrollAttribute,
  anchorRef,
}: {
  /** Changing this (the view switch) rebuilds the height model — different row semantics. */
  resetKey: string;
  rowCount: number;
  estimatedRowHeight: number;
  overscan: number;
  renderRow: (index: number) => ReactNode;
  onViewportWidth: (width: number) => void;
  footer: ReactNode;
  /** The scroller container's data attribute name (probe targeting). */
  scrollAttribute?: string;
  anchorRef?: React.MutableRefObject<ScrollAnchor | null>;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const modelRef = useRef<ScrollerModel>({
    ...createHeightModel(0, estimatedRowHeight),
    resetKey,
  });
  const [scrollTop, setScrollTop] = useState(0);
  const [viewport, setViewport] = useState(0);
  const [revision, setRevision] = useState(0);
  const rafPending = useRef<number | null>(null);

  // The scroll anchor (TODO-B2-03 item 2).
  const anchorState = useRef<{ scrollTop: number; entryOffsetY: number } | null>(null);

  const captureAnchor = useCallback((entryIndex: number) => {
    const container = containerRef.current;
    if (!container) return;
    anchorState.current = {
      scrollTop: container.scrollTop,
      entryOffsetY: offsetY(modelRef.current, entryIndex),
    };
  }, []);

  const restoreAnchor = useCallback((newEntryIndex: number) => {
    const container = containerRef.current;
    const anchor = anchorState.current;
    if (!container || !anchor) return;
    anchorState.current = null;
    const newOffsetY = offsetY(modelRef.current, newEntryIndex);
    const delta = newOffsetY - anchor.entryOffsetY;
    container.scrollTop = anchor.scrollTop + delta;
    setScrollTop(container.scrollTop);
  }, []);

  useEffect(() => {
    if (anchorRef) {
      anchorRef.current = { captureAnchor, restoreAnchor };
    }
    return () => {
      if (anchorRef) anchorRef.current = null;
    };
  }, [anchorRef, captureAnchor, restoreAnchor]);

  // Rebuild/resize the model as the rows change. Idempotent per render
  // (the same inputs rebuild the same model), so Strict Mode's double
  // render is safe.
  if (modelRef.current.resetKey !== resetKey || modelRef.current.count !== rowCount) {
    const previous = modelRef.current;
    modelRef.current =
      previous.resetKey !== resetKey || previous.count === 0
        ? { ...createHeightModel(rowCount, estimatedRowHeight), resetKey }
        : { ...resizeHeightModel(previous, rowCount, estimatedRowHeight), resetKey };
  }
  const model = modelRef.current;

  // The container's size: the viewport height for the window, the width
  // for the grid's column count.
  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const observer = new ResizeObserver(() => {
      setViewport(container.clientHeight);
      onViewportWidth(container.clientWidth);
    });
    observer.observe(container);
    setViewport(container.clientHeight);
    onViewportWidth(container.clientWidth);
    return () => observer.disconnect();
  }, [onViewportWidth]);

  // The scroll: rAF-throttled — one window update per frame at most.
  const handleScroll = useCallback(() => {
    if (rafPending.current !== null) return;
    rafPending.current = window.requestAnimationFrame(() => {
      rafPending.current = null;
      const container = containerRef.current;
      if (container) setScrollTop(container.scrollTop);
    });
  }, []);
  useEffect(
    () => () => {
      if (rafPending.current !== null) window.cancelAnimationFrame(rafPending.current);
    },
    [],
  );

  // The row measurement: heights flow back into the model; a change
  // shifts only the offsets after the row (the suffix recompute).
  //
  // Circuit breaker: the ResizeObserver callback bumps `revision`, the
  // effect re-observes, the observer fires immediately, bumping
  // `revision` again — a measure→render→measure loop. Two guards:
  // 1. If a row's measured height hasn't changed, skip the revision
  //    bump (setMeasuredHeight already returns false for no-change, but
  //    we also unobserve to stop the observer from re-firing for the
  //    same stable height).
  // 2. A revision budget caps the loop: after `REVISION_BUDGET`
  //    revisions the observer stops bumping (convergence is expected;
  //    a runaway loop is a bug, not a render path).
  const revisionCount = useRef(0);
  const REVISION_BUDGET = 50;
  const win = visibleWindow(model, scrollTop, viewport, overscan);
  useLayoutEffect(() => {
    // Reset the revision budget for this window membership — the budget
    // caps revisions per *window* (per start/end/resetKey change), not
    // across the component's entire lifecycle. Without this reset a long
    // scroll session would exhaust the budget and stop converging.
    revisionCount.current = 0;
    const container = containerRef.current;
    if (!container) return;
    const rows = Array.from(container.querySelectorAll<HTMLElement>("[data-vrow]"));
    if (rows.length === 0) return;
    const observer = new ResizeObserver((records) => {
      let changed = false;
      for (const record of records) {
        const element = record.target as HTMLElement;
        const index = Number(element.dataset.vrow);
        if (Number.isInteger(index)) {
          const didChange = setMeasuredHeight(modelRef.current, index, element.offsetHeight);
          if (didChange) {
            changed = true;
          } else {
            // Height is stable for this row: unobserve to stop the
            // measure→render→measure feedback (the circuit breaker).
            observer.unobserve(element);
          }
        }
      }
      if (changed) {
        revisionCount.current += 1;
        if (revisionCount.current <= REVISION_BUDGET) {
          setRevision((value) => value + 1);
        }
      }
    });
    for (const row of rows) observer.observe(row);
    return () => observer.disconnect();
    // Re-observe whenever the window's membership changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [win.start, win.end, rowCount, resetKey, revision]);

  const rows: ReactNode[] = [];
  for (let index = win.start; index < win.end; index += 1) {
    rows.push(
      <div
        key={index}
        data-vrow={index}
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          transform: `translateY(${offsetY(model, index)}px)`,
        }}
      >
        {renderRow(index)}
      </div>,
    );
  }

  return (
    <div
      ref={containerRef}
      onScroll={handleScroll}
      className="relative min-h-0 flex-1 overflow-y-auto"
      {...(scrollAttribute ? { [scrollAttribute]: "true" } : {})}
    >
      <div style={{ height: totalHeight(model) }} aria-hidden="true" />
      {rows}
      {footer}
    </div>
  );
}

/** The scroller's height model plus the row-semantics reset key. */
interface ScrollerModel extends HeightModel {
  /** The `resetKey` the model was built under (the view switch). */
  resetKey: string;
}
