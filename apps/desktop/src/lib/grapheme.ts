export const graphemes = typeof Intl.Segmenter === 'function'
  ? new Intl.Segmenter(undefined, { granularity: 'grapheme' }) : null;

/** At a leading surrogate WebKit can include the previous cluster. Ask
 * about the same code point's trailing unit to get its true start. */
export function clusterAt(parts: Intl.Segments | undefined, text: string, at: number) {
  if (!parts || !Number.isInteger(at) || at < 0 || at >= text.length) return;
  return parts.containing(text.codePointAt(at)! > 0xffff ? at + 1 : at);
}
