// T11: brand identity constants + the splash wordmark letter model.
// Pure: the visual treatment is covered by Playwright QA and screenshots.
import { describe, expect, it } from 'vitest';
import * as brand from '../lib/brand';
import {
  BRAND_NAME,
  WORDMARK_TEXT,
  brandHomeLabel,
  splitWordmark,
} from '../lib/brand';

describe('TruongCode brand + splash wordmark model (T11)', () => {
  it('keeps the TruongCode name and lowercase truongcode wordmark', () => {
    expect(BRAND_NAME).toBe('TruongCode');
    expect(WORDMARK_TEXT).toBe('truongcode');
    expect(WORDMARK_TEXT).toBe(WORDMARK_TEXT.toLowerCase());
    expect(brandHomeLabel()).not.toContain('Local-first');
    expect(brandHomeLabel()).toBe('TruongCode — Home');
  });

  it('keeps the splash wordmark-only: no tagline/caption constant remains (T21)', () => {
    expect('BRAND_TAGLINE' in brand).toBe(false);
    expect(brandHomeLabel()).toBe('TruongCode — Home');
    expect(Object.keys(brand).filter((key) => /TAGLINE|CAPTION/i.test(key))).toEqual([]);
  });

  it('splits the wordmark into staggered per-letter blocks: solid "truong" + outlined "code"', () => {
    const letters = splitWordmark();
    expect(letters.map((letter) => letter.char).join('')).toBe('truongcode');
    expect(letters).toHaveLength(10);
    expect(letters.map((letter) => letter.index)).toEqual([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    expect(letters.filter((letter) => letter.part === 'solid').map((letter) => letter.char).join('')).toBe('truong');
    expect(letters.filter((letter) => letter.part === 'outline').map((letter) => letter.char).join('')).toBe('code');
    expect(letters[0]).toEqual({ char: 't', index: 0, part: 'solid' });
    expect(letters[9]).toEqual({ char: 'e', index: 9, part: 'outline' });
  });

  it('handles custom/short text without breaking the split', () => {
    expect(splitWordmark('')).toEqual([]);
    expect(splitWordmark('abc').every((letter) => letter.part === 'solid')).toBe(true);
    expect(splitWordmark('abcdef').map((letter) => letter.part)).toEqual([
      'solid',
      'solid',
      'outline',
      'outline',
      'outline',
      'outline',
    ]);
  });
});
