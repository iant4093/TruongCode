import { useEffect, useState, type CSSProperties } from 'react';
import { ensureHighlighter, isHighlighterReady } from '../lib/highlight';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { mergeHighlightSegments, type ReviewHighlightSegment } from '../lib/reviewHighlight';

/** Only download syntax grammars for a supported, bounded source or diff. */
export function useCodeHighlight(highlightable: boolean) {
  const [highlightReady, setHighlightReady] = useState<boolean>(() => isHighlighterReady());
  const [highlightFailed, setHighlightFailed] = useState(false);
  const [appearanceTick, setAppearanceTick] = useState(0);

  useEffect(() => {
    if (!highlightable || highlightReady) return undefined;
    let cancelled = false;
    void ensureHighlighter().then((ok) => {
      if (cancelled) return;
      if (ok) setHighlightReady(true);
      else setHighlightFailed(true);
    });
    return () => {
      cancelled = true;
    };
  }, [highlightable, highlightReady]);

  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onAppearanceChange = () => setAppearanceTick((tick) => tick + 1);
    window.addEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
  }, []);

  return { highlightReady, highlightFailed, appearanceTick };
}

export function tokenStyle(segment: ReviewHighlightSegment): CSSProperties | undefined {
  const style: CSSProperties = {};
  if (segment.color !== undefined) style.color = segment.color;
  if (segment.italic) style.fontStyle = 'italic';
  if (segment.bold) style.fontWeight = 700;
  const decoration = [
    segment.underline ? 'underline' : '',
    segment.strike ? 'line-through' : '',
  ]
    .filter((part) => part.length > 0)
    .join(' ');
  if (decoration.length > 0) style.textDecoration = decoration;
  return Object.keys(style).length > 0 ? style : undefined;
}

/** Token spans for one line; textContent equals the raw line (verified upstream). */
export function HighlightedLine({ segments }: { segments: readonly ReviewHighlightSegment[] }) {
  const merged = mergeHighlightSegments(segments);
  return (
    <>
      {merged.map((segment, index) => (
        <span
          // Token order is stable for a given line/theme; index keys keep the
          // spans stable across comment/composer re-renders.
          key={index}
          className="diff-token"
          style={tokenStyle(segment)}
        >
          {segment.text}
        </span>
      ))}
    </>
  );
}
