import { useLayoutEffect, useRef, useState } from 'react';
import { Check, Laptop, RotateCw, Smartphone, Tablet, X } from 'lucide-react';
import type { BrowserViewport, BrowserViewportSize } from '../contract';
import { BROWSER_VIEWPORT_PRESETS, viewportDimension, viewportMatch } from '../lib/browserViewport';

const icons = [Smartphone, Tablet, Laptop] as const;

export function BrowserViewportControls({ viewport, busy, onChange }: {
  viewport: BrowserViewport;
  busy: boolean;
  onChange: (size: BrowserViewportSize | null) => void;
}) {
  const { width, height, rendered_width: shownWidth, rendered_height: shownHeight } = viewport;
  const [x, setX] = useState(String(width));
  const [y, setY] = useState(String(height));
  const widthInput = useRef<HTMLInputElement>(null);
  const heightInput = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  // Keep an edit intact during a native resize or an unrelated state poll.
  useLayoutEffect(() => {
    setX(String(width));
    setY(String(height));
  }, [width, height]);
  const dirty = x !== String(width) || y !== String(height);
  const w = viewportDimension(x);
  const h = viewportDimension(y);
  const invalid = w === null || h === null;
  const constrained = shownWidth !== width || shownHeight !== height;
  const resetDraft = () => { setX(String(width)); setY(String(height)); };
  function apply(rotate: boolean) {
    if (busy || composing.current) return;
    if (w === null || h === null) {
      (w === null ? widthInput : heightInput).current?.focus();
      return;
    }
    const next = rotate ? { width: h, height: w } : { width: w, height: h };
    if (viewportMatch(viewport, next)) resetDraft();
    else onChange(next);
  }
  return (
    <form className="browser-viewport" id="browser-viewport" aria-label="Responsive viewport size"
      data-browser-viewport aria-busy={busy} onSubmit={(event) => { event.preventDefault(); apply(false); }}
      onCompositionStart={() => { composing.current = true; }}
      onCompositionEnd={() => { composing.current = false; }}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing || event.keyCode === 229 || composing.current) {
          event.stopPropagation();
          return;
        }
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          if (busy || event.repeat) return;
          if (dirty) resetDraft();
          else onChange(null);
        } else if (event.repeat && (event.key === 'Enter' || event.key === ' ')) {
          event.preventDefault();
        }
      }}
    >
      <div className="browser-viewport-presets" role="group" aria-label="Viewport presets">
        {BROWSER_VIEWPORT_PRESETS.map(({ label, width, height }, index) => {
          const Icon = icons[index];
          const selected = viewportMatch(viewport, { width, height });
          return <button type="button" className={'browser-tool-button' + (selected ? ' is-active' : '')}
            key={label} aria-label={label} title={label + ' · ' + width + ' × ' + height}
            aria-pressed={selected} aria-disabled={busy || undefined} data-browser-viewport-preset={label}
            onClick={() => {
              if (busy) return;
              if (selected) resetDraft();
              else onChange({ width, height });
            }}>
            <Icon size={14} aria-hidden="true" /><span>{label}</span>
          </button>;
        })}
      </div>
      <div className="browser-viewport-fields">
        <input ref={widthInput} type="text" inputMode="numeric" autoComplete="off"
          aria-label="Viewport width in pixels" aria-invalid={w === null} data-browser-viewport-width
          readOnly={busy} value={x} onChange={(event) => setX(event.currentTarget.value)} />
        <span aria-hidden="true">×</span>
        <input ref={heightInput} type="text" inputMode="numeric" autoComplete="off"
          aria-label="Viewport height in pixels" aria-invalid={h === null} data-browser-viewport-height
          readOnly={busy} value={y} onChange={(event) => setY(event.currentTarget.value)} />
        <button type="submit" className="browser-tool-icon" aria-label="Apply viewport size"
          aria-disabled={busy || !dirty || invalid} title="Apply size (Enter)" data-browser-viewport-apply>
          <Check size={14} aria-hidden="true" />
        </button>
        <button type="button" className="browser-tool-icon" aria-label="Rotate viewport"
          aria-disabled={busy || invalid} title="Swap width and height" data-browser-viewport-rotate
          onClick={(event) => { if (event.detail <= 1) apply(true); }}>
          <RotateCw size={14} aria-hidden="true" />
        </button>
      </div>
      <output data-browser-viewport-size data-constrained={constrained}
        title={invalid ? 'Enter two whole numbers from 1 to 4096.' : constrained ?
          'The available space and page zoom limit this size. Enlarge the dock or zoom out.' :
          'Page size in CSS pixels. This changes layout only.'}>
        {invalid ? 'Use 1–4096 px' : (constrained ? 'Shown ' : '') + shownWidth + ' × ' + shownHeight}
      </output>
      <button type="button" className="browser-tool-icon" aria-label="Reset viewport"
        title="Return to full dock size" aria-disabled={busy || undefined} data-browser-viewport-reset
        onClick={() => { if (!busy) onChange(null); }}>
        <X size={14} aria-hidden="true" />
      </button>
    </form>
  );
}
