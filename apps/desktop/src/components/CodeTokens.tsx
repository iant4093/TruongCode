import { useEffect, useState, type CSSProperties } from 'react';
import { ensureHighlighter, isHighlighterReady, onThemeRecovery } from '../lib/highlight';
import { currentShikiTheme, type CodeThemeId } from '../lib/themes';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { mergeHighlightSegments, type ReviewHighlightSegment } from '../lib/reviewHighlight';

/** Only download syntax grammars for a supported, bounded source or diff. */
export function useCodeHighlight(language: string | null) {
  const [failed, setFailed] = useState<{ language: string; theme: CodeThemeId } | null>(null);
  const [appearanceTick, setAppearanceTick] = useState(0);
  const theme = language ? currentShikiTheme() : null;
  const highlightReady = !!language && !!theme && isHighlighterReady(language, theme);

  useEffect(() => {
    if (!language || !theme || highlightReady) return;
    let cancelled = false;
    let unsubscribe: (() => void) | undefined;
    setFailed(null);
    const refresh = () => {
      if (!cancelled && currentShikiTheme() === theme) setAppearanceTick((tick) => tick + 1);
    };
    void ensureHighlighter(language).then((ok) => {
      if (cancelled || currentShikiTheme() !== theme) return;
      if (ok || isHighlighterReady(language, theme)) refresh();
      else {
        setFailed({ language, theme });
        unsubscribe = onThemeRecovery(theme, refresh);
      }
    });
    return () => { cancelled = true; unsubscribe?.(); };
  }, [language, theme, highlightReady]);

  useEffect(() => {
    if (!language || typeof window === 'undefined') return;
    const onAppearanceChange = () => setAppearanceTick((tick) => tick + 1);
    window.addEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
    return () => window.removeEventListener(APPEARANCE_CHANGE_EVENT, onAppearanceChange);
  }, [language]);

  const highlightFailed = !highlightReady && failed?.language === language && failed.theme === theme;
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
