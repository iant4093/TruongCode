import { useEffect, useState, type CSSProperties } from 'react';
import { ensureHighlighter, isHighlighterReady } from '../lib/highlight';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { mergeHighlightSegments, type ReviewHighlightSegment } from '../lib/reviewHighlight';

/** Only download syntax grammars for a supported, bounded source or diff. */
export function useCodeHighlight(language: string | null) {
  const [failed, setFailed] = useState<string | null>(null);
  const [appearanceTick, setAppearanceTick] = useState(0);
  const highlightReady = !!language && isHighlighterReady(language);

  useEffect(() => {
    if (!language || highlightReady) return;
    let cancelled = false;
    void ensureHighlighter(language).then((ok) => {
      if (cancelled) return;
      if (ok) setAppearanceTick((tick) => tick + 1);
      else setFailed(language);
    });
    return () => { cancelled = true; };
  }, [language, highlightReady]);

  useEffect(() => {
    if (!language || typeof window === 'undefined') return;
    const onAppearanceChange = () => setAppearanceTick((tick) => tick + 1);
    window.addEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
  }, [language]);

  return { highlightReady, highlightFailed: !!language && failed === language, appearanceTick };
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
