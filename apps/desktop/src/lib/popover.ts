// Pure fixed-position popover placement shared by the composer model dropdown
// and the recent-project menu. Both triggers can sit near the bottom edge of
// the window (the composer) or against the top (sidebar / breadcrumb), so the
// menu flips upward when there is not enough room below and always stays
// inside the viewport.

/** The subset of `DOMRect` placement needs (keeps this module DOM-free). */
export interface AnchorRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

/** Viewport dimensions (`window.innerWidth` / `window.innerHeight`). */
export interface ViewportSize {
  width: number;
  height: number;
}

export interface PopoverOptions {
  /** Smallest menu width; the viewport can still shrink it below this. */
  minWidth?: number;
  /** Preferred menu width; defaults to the anchor width, clamped to `minWidth`. */
  preferredWidth?: number;
  /** Align the menu to the anchor's start (default) or end edge. */
  align?: 'start' | 'end';
  /** Minimum distance from every viewport edge in pixels (default 8). */
  inset?: number;
  /** Gap between the anchor and the menu in pixels (default 5). */
  gap?: number;
  /** Hard cap on menu height in pixels (default 320). */
  maxHeight?: number;
  /** Height the menu wants before flipping upward to find room (default 240). */
  estimatedHeight?: number;
}

export interface PopoverPlacement {
  side: 'up' | 'down';
  left: number;
  width: number;
  maxHeight: number;
  /** Set when `side === 'down'`. */
  top?: number;
  /** Set when `side === 'up'` (distance from the viewport bottom). */
  bottom?: number;
}

/**
 * Place a fixed-position popover relative to an anchor rect.
 *
 * The menu opens downward by default. When the space below is smaller than
 * `estimatedHeight` and the space above is larger, it flips upward — which is
 * what keeps the composer's model menu fully visible above the input at the
 * bottom of the window. `maxHeight` is clamped to the available space on the
 * chosen side so a long list scrolls instead of leaving the viewport, and the
 * horizontal position is clamped to the viewport with `inset` on both sides.
 */
export function placePopover(
  anchor: AnchorRect,
  viewport: ViewportSize,
  options: PopoverOptions = {},
): PopoverPlacement {
  const inset = Math.max(0, options.inset ?? 8);
  const gap = Math.max(0, options.gap ?? 5);
  const maxHeightCap = Math.max(0, options.maxHeight ?? 320);
  const estimatedHeight = Math.max(0, options.estimatedHeight ?? 240);
  const below = Math.max(0, viewport.height - anchor.bottom - inset - gap);
  const above = Math.max(0, anchor.top - inset - gap);
  const wanted = Math.min(estimatedHeight, maxHeightCap);
  const side: 'up' | 'down' = below < wanted && above > below ? 'up' : 'down';
  const available = side === 'up' ? above : below;
  const minWidth = Math.max(0, options.minWidth ?? 0);
  const preferredWidth =
    options.preferredWidth ?? Math.max(minWidth, Number.isFinite(anchor.width) ? anchor.width : 0);
  const width = Math.min(
    Math.max(0, viewport.width - 2 * inset),
    Math.max(minWidth, preferredWidth),
  );
  const rawLeft = options.align === 'end' ? anchor.right - width : anchor.left;
  const left = Math.max(inset, Math.min(rawLeft, Math.max(inset, viewport.width - width - inset)));
  return {
    side,
    left,
    width,
    maxHeight: Math.max(0, Math.min(maxHeightCap, available)),
    ...(side === 'up'
      ? { bottom: Math.max(0, viewport.height - anchor.top + gap) }
      : { top: Math.max(0, anchor.bottom + gap) }),
  };
}
