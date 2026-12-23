import { expect, it, vi } from 'vitest';
import {
  preferredTerminalHeight, terminalHeightLimit, TERMINAL_DEFAULT_HEIGHT, TERMINAL_HEIGHT_STORAGE_KEY,
  TERMINAL_MIN_HEIGHT,
} from '../lib/terminal';

it('budgets the terminal against both logical viewport and available editor space', () => {
  // 940×620 at 120%. Window chrome and tabs consume part of the viewport.
  expect(terminalHeightLimit(620 / 1.2, 428)).toBe(256);
  expect(terminalHeightLimit(620 / 1.2, 428, true)).toBe(156);
  expect(terminalHeightLimit(920, 900)).toBe(552);
  expect(terminalHeightLimit(920, 900, true)).toBe(552);
  expect(terminalHeightLimit(200, 100, true)).toBe(TERMINAL_MIN_HEIGHT);
  expect(terminalHeightLimit(Number.NaN, Number.POSITIVE_INFINITY)).toBe(480);
});

it('keeps the unscaled preferred height without writing during a temporary clamp', () => {
  const storage = { getItem: vi.fn(() => '520'), setItem: vi.fn() };
  const preferred = preferredTerminalHeight(storage);
  expect(storage.getItem).toHaveBeenCalledWith(TERMINAL_HEIGHT_STORAGE_KEY);
  expect(preferred).toBe(520);
  expect(Math.min(preferred, terminalHeightLimit(620 / 1.2, 432))).toBe(260);
  expect(Math.min(preferred, terminalHeightLimit(1100 / 1.2, 820))).toBe(520);
  expect(storage.setItem).not.toHaveBeenCalled();
  for (const value of ['0', 'invalid', 'Infinity', '1e80', '-260']) {
    storage.getItem.mockReturnValue(value);
    expect(preferredTerminalHeight(storage)).toBe(TERMINAL_DEFAULT_HEIGHT);
  }
  expect(preferredTerminalHeight(null)).toBe(TERMINAL_DEFAULT_HEIGHT);
});
