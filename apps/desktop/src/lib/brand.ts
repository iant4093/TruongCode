// Brand identity constants + the wordmark letter model (T11).
// Kept pure so vitest can lock the splash wordmark text/stagger model down
// without a DOM; the visual treatment lives in BrandWordmark.tsx/workbench.css.

export const BRAND_NAME = 'TruongCode';
export const BRAND_TAGLINE = 'Local-first AI coding workbench';
/** Lowercase splash wordmark shown only on the new-thread draft. */
export const WORDMARK_TEXT = 'truongcode';

export interface WordmarkLetter {
  char: string;
  /** 0-based position used for the staggered entrance/shimmer delays. */
  index: number;
  /** "truong" is the solid half, "code" the outlined/accent half. */
  part: 'solid' | 'outline';
}

/** Split the wordmark into per-letter animation blocks (`truong` + `code`). */
export function splitWordmark(text: string = WORDMARK_TEXT): WordmarkLetter[] {
  const chars = Array.from(text);
  const splitAt = chars.length - 4;
  return chars.map((char, index) => ({
    char,
    index,
    part: splitAt > 0 && index >= splitAt ? 'outline' : 'solid',
  }));
}

/** Accessible label for the always-visible sidebar brand button. */
export function brandHomeLabel(): string {
  return `${BRAND_NAME} — Home`;
}
