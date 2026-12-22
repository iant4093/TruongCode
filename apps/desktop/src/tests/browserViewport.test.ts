import { describe, expect, it } from 'vitest';
import { BROWSER_VIEWPORT_PRESETS, viewportDimension, viewportMatch } from '../lib/browserViewport';

describe('responsive viewport dimensions', () => {
  it('accepts bounded integer pixel sizes only', () => {
    for (const invalid of ['', '0', '4097', '12.1', '0x10', '1e2', '12 ', '-1', '９', '99999']) {
      expect(viewportDimension(invalid)).toBeNull();
    }
    expect(viewportDimension('1')).toBe(1);
    expect(viewportDimension('390')).toBe(390);
    expect(viewportDimension('4096')).toBe(4096);
  });

  it('keeps the requested orientation independent of the constrained display', () => {
    for (const size of BROWSER_VIEWPORT_PRESETS) {
      expect(viewportMatch(size, { width: size.width, height: size.height })).toBe(true);
      expect(viewportMatch(size, { width: size.height, height: size.width })).toBe(false);
    }
  });
});
