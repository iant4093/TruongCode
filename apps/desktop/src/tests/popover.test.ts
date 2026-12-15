// Pure fixed-position popover placement: the composer model dropdown and the
// recent-project menu must flip upward near the bottom edge and stay inside
// the viewport at both 1440×920 and 940×640.
import { describe, expect, it } from 'vitest';
import { placePopover, type AnchorRect } from '../lib/popover';

function anchor(left: number, top: number, width: number, height: number): AnchorRect {
  return { left, top, width, height, right: left + width, bottom: top + height };
}

const COMPOSER_1440: AnchorRect = anchor(260, 850, 180, 30);
const COMPOSER_940: AnchorRect = anchor(294, 588, 176, 32);
const SIDEBAR_PROJECT_940: AnchorRect = anchor(10, 96, 188, 28);

describe('placePopover', () => {
  it('flips the composer model dropdown upward at 1440×920', () => {
    const placement = placePopover(
      COMPOSER_1440,
      { width: 1440, height: 920 },
      { minWidth: 172, maxHeight: 256, estimatedHeight: 2 * 34 + 12 },
    );
    expect(placement.side).toBe('up');
    expect(placement.bottom).toBe(920 - 850 + 5);
    expect(placement.top).toBeUndefined();
    expect(placement.left).toBe(260);
    expect(placement.width).toBe(180);
    expect(placement.maxHeight).toBe(256);
  });

  it('flips the composer model dropdown upward at 940×640', () => {
    const placement = placePopover(
      COMPOSER_940,
      { width: 940, height: 640 },
      { minWidth: 172, maxHeight: 256, estimatedHeight: 2 * 34 + 12 },
    );
    expect(placement.side).toBe('up');
    expect(placement.bottom).toBe(640 - 588 + 5);
    expect(placement.maxHeight).toBe(256);
    expect(placement.left).toBe(294);
    expect(placement.left + placement.width).toBeLessThanOrEqual(940 - 8);
  });

  it('opens the sidebar project menu downward below the trigger', () => {
    const placement = placePopover(
      SIDEBAR_PROJECT_940,
      { width: 940, height: 640 },
      { minWidth: 280, preferredWidth: 320, maxHeight: 360, estimatedHeight: 380 },
    );
    expect(placement.side).toBe('down');
    expect(placement.top).toBe(96 + 28 + 5);
    expect(placement.left).toBe(10);
    expect(placement.width).toBe(320);
    expect(placement.maxHeight).toBe(360);
    expect(placement.bottom).toBeUndefined();
    // The portal is not clipped by the 208px sidebar.
    expect(placement.left + placement.width).toBeGreaterThan(208);
  });

  it('opens the composer project menu upward and inside the viewport at 940×640', () => {
    const placement = placePopover(
      anchor(256, 588, 88, 24),
      { width: 940, height: 640 },
      { minWidth: 280, preferredWidth: 320, maxHeight: 360, estimatedHeight: 380 },
    );
    expect(placement.side).toBe('up');
    expect(placement.left).toBe(256);
    expect(placement.width).toBe(320);
    expect(placement.bottom).toBe(640 - 588 + 5);
    expect(placement.maxHeight).toBe(360);
    expect(placement.left + placement.width).toBeLessThanOrEqual(940 - 8);
  });

  it('clamps horizontally against both viewport edges', () => {
    const right = placePopover(
      anchor(900, 60, 100, 28),
      { width: 940, height: 640 },
      { minWidth: 280, preferredWidth: 320, maxHeight: 360, estimatedHeight: 380, align: 'start' },
    );
    expect(right.left).toBe(940 - 320 - 8);
    expect(right.left + right.width).toBe(940 - 8);

    const left = placePopover(
      anchor(-40, 60, 100, 28),
      { width: 940, height: 640 },
      { minWidth: 280, preferredWidth: 320, maxHeight: 360, estimatedHeight: 380 },
    );
    expect(left.left).toBe(8);

    const end = placePopover(
      anchor(700, 60, 100, 28),
      { width: 940, height: 640 },
      { preferredWidth: 200, align: 'end', estimatedHeight: 100 },
    );
    expect(end.left).toBe(700 + 100 - 200);
  });

  it('shrinks the menu to the viewport when the window is narrower than the menu', () => {
    const placement = placePopover(
      anchor(10, 60, 100, 28),
      { width: 300, height: 640 },
      { minWidth: 280, preferredWidth: 320, maxHeight: 360, estimatedHeight: 380 },
    );
    expect(placement.width).toBe(300 - 16);
    expect(placement.left).toBe(8);
    expect(placement.left + placement.width).toBe(300 - 8);
  });

  it('clamps maxHeight to the space available on the chosen side', () => {
    const down = placePopover(
      anchor(20, 20, 180, 28),
      { width: 400, height: 300 },
      { minWidth: 172, maxHeight: 360, estimatedHeight: 360 },
    );
    expect(down.side).toBe('down');
    expect(down.top).toBe(53);
    expect(down.maxHeight).toBe(300 - 48 - 8 - 5);

    const up = placePopover(
      anchor(40, 250, 180, 30),
      { width: 400, height: 400 },
      { minWidth: 172, maxHeight: 360, estimatedHeight: 360 },
    );
    expect(up.side).toBe('up');
    expect(up.maxHeight).toBe(250 - 8 - 5);
    expect(up.bottom).toBe(400 - 250 + 5);
  });

  it('stays downward when both sides are short and below is the larger half', () => {
    const placement = placePopover(
      anchor(20, 130, 180, 30),
      { width: 400, height: 300 },
      { minWidth: 172, maxHeight: 240, estimatedHeight: 240 },
    );
    expect(placement.side).toBe('down');
    expect(placement.maxHeight).toBe(300 - 160 - 8 - 5);
  });

  it('uses the anchor width when no preferred width is given and respects minWidth', () => {
    const narrow = placePopover(
      anchor(40, 60, 80, 28),
      { width: 940, height: 640 },
      { minWidth: 172, estimatedHeight: 80 },
    );
    expect(narrow.width).toBe(172);
    const wide = placePopover(
      anchor(40, 60, 300, 28),
      { width: 940, height: 640 },
      { minWidth: 172, estimatedHeight: 80 },
    );
    expect(wide.width).toBe(300);
  });
});
