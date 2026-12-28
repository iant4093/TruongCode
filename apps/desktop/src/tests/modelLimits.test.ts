import { expect, it } from 'vitest';
import { compactInput, modelLimits } from '../lib/modelLimits';

it('validates the independent input maximum without guessing a reservation from the output maximum', () => {
  const base = { context_window: 400_000, max_output: 128_000 };
  expect(modelLimits(base)).toBeUndefined();
  expect(modelLimits({ ...base, max_input: 300_000 })).toEqual({ input: 300_000, output: 128_000 });
  expect(modelLimits({ context_window: 0, max_input: 272_000 })).toEqual({ input: 272_000 });
  expect(modelLimits({ ...base, max_input: 400_000, max_output: NaN })).toEqual({ input: 400_000 });
  for (const max_input of [null, '', '100', 0, -1, 1.25, Infinity, NaN, 400_001, 0x1_0000_0000]) {
    expect(modelLimits({ ...base, max_input: max_input as number })).toBeUndefined();
  }
  expect(modelLimits({ context_window: 0, max_input: 0x1_0000_0000 })).toBeUndefined();
  expect(compactInput(272_999)).toBe('272,999 input');
  expect(compactInput(1_000_000)).toBe('1M input');
});
