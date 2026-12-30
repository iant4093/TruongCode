import { useMemo, useRef, useState } from 'react';
import {
  confirmEnterLayout, currentEnterLayout, reviewEnterLayout, type EnterLayout, type EnterReview,
} from '../lib/composerShortcuts';
import { effectiveKeymap, type KeymapOverrides } from '../lib/keymap';

interface Props {
  overrides: KeymapOverrides;
  isMac: boolean;
  onApply: (next: KeymapOverrides, expected: KeymapOverrides) => boolean;
}

export function ComposerShortcuts({ overrides, isMac, onApply }: Props) {
  const active = useMemo(() => currentEnterLayout(effectiveKeymap(overrides, isMac)), [overrides, isMac]);
  const [review, setReview] = useState<EnterReview | string | null>(null);
  const wrap = useRef<HTMLDivElement>(null);
  const offer = typeof review === 'string' ? null : review;

  function close() {
    setReview(null);
    wrap.current?.focus();
  }

  function apply(selected: EnterReview) {
    const next = confirmEnterLayout(overrides, isMac, selected);
    if (!next) {
      setReview('Shortcuts changed. Review the current bindings before trying again.');
      return;
    }
    close();
    onApply(next, overrides);
  }

  return (
    <div className="composer-shortcuts" role="group" aria-label="Enter shortcuts" ref={wrap} tabIndex={-1}
      onKeyDown={event => {
        if (event.key !== 'Escape' || !review || event.nativeEvent.isComposing) return;
        event.preventDefault();
        event.stopPropagation();
        close();
      }}>
      <div className="shortcut-actions">
        <span className="shortcut-description" aria-live="polite">Enter shortcuts · {active}</span>
        {(['TruongCode', 'OpenCode'] as const).filter(layout => layout !== active).map((layout: EnterLayout) => (
          <button type="button" key={layout} className="button button-quiet shortcut-action-btn"
            data-enter-layout={layout} aria-expanded={offer?.layout === layout}
            onClick={() => setReview(reviewEnterLayout(overrides, isMac, layout))}>
            Review {layout}
          </button>
        ))}
      </div>
      {typeof review === 'string' && <div className="shortcut-description" role="alert">{review}</div>}
      {offer && (
        <div className="composer-enter-review" aria-label={offer.layout + ' Enter shortcuts'} role="region">
          <span className="shortcut-description">Only Enter shortcuts in the prompt will change.</span>
          <ul>
            {offer.changes.map(change => (
              <li key={change.chord}>
                <kbd className="shortcut-key">{change.chord}</kbd>
                <span>{change.from} → <strong>{change.to}</strong></span>
              </li>
            ))}
          </ul>
          <div className="shortcut-actions">
            <button type="button" className="button button-primary shortcut-action-btn" data-enter-apply
              onClick={() => apply(offer)}>Apply {offer.layout}</button>
            <button type="button" className="button button-quiet shortcut-action-btn" data-enter-cancel
              onClick={close}>Cancel</button>
          </div>
        </div>
      )}
    </div>
  );
}
