// TruongCode splash wordmark (T11).
//
// A TruongCode-owned identity, not OpenCode's monolithic blocky lettering:
// a rounded heavy lowercase `truongcode` split into a solid gradient "truong"
// half and a stroked "code" half, layered over an offset outline echo, with a
// small real app-icon mark, a fine dot-grid + soft aura, a one-shot light
// sweep and staggered letter rise/fade on mount. Decorative only: the wrapper
// is aria-hidden and the surrounding new-thread section already labels the
// view; keyboard/composer semantics are untouched. The `new-thread-wordmark`
// class stays on the root for existing hooks and the Interface chime trigger.
//
// Reduced motion: the global reduce-motion rules (`data-reduce-motion="on"` /
// `prefers-reduced-motion` under System) set `animation: none !important`, and
// every animated property's base style is the final visible state, so the
// wordmark simply appears static — no JS motion branch needed.
import type { CSSProperties } from 'react';
import { splitWordmark, WORDMARK_TEXT } from '../lib/brand';

type LetterStyle = CSSProperties & { '--i': number };

function WordmarkLetters({ layer }: { layer: 'solid' | 'outline' }) {
  return (
    <span className={`brand-wordmark-layer brand-wordmark-layer-${layer}`}>
      {splitWordmark().map((letter) => (
        <span
          key={`${layer}-${letter.index}`}
          className={`brand-wordmark-letter brand-wordmark-letter-${letter.part}`}
          data-wordmark-letter={letter.index}
          style={{ '--i': letter.index } as LetterStyle}
        >
          {letter.char}
        </span>
      ))}
    </span>
  );
}

export function BrandWordmark({ className = '' }: { className?: string }) {
  return (
    <div className={`new-thread-wordmark brand-wordmark ${className}`.trim()} aria-hidden="true">
      <span className="brand-wordmark-aura" />
      <span className="brand-wordmark-grid" />
      <div className="brand-wordmark-lockup">
        <span className="brand-wordmark-mark">
          <img src="/app-icon.png" width={44} height={44} alt="" draggable={false} />
        </span>
        <span className="brand-wordmark-text" data-text={WORDMARK_TEXT}>
          <span className="brand-wordmark-echo" aria-hidden="true">
            <WordmarkLetters layer="outline" />
          </span>
          <WordmarkLetters layer="solid" />
        </span>
      </div>
      <span className="brand-wordmark-caption">
        <span className="brand-wordmark-rule" />
        <span className="brand-wordmark-tag">Local-first · Native runtime</span>
        <span className="brand-wordmark-rule" />
      </span>
    </div>
  );
}
