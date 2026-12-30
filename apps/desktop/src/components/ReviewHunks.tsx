import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { ChevronDown, ChevronUp } from 'lucide-react';
import { hunkViewport, visibleHunk, type HunkChoice, type HunkStep } from '../lib/reviewHunks';
import { canStepReview } from '../lib/reviewKeys';

type Position = { index: number; count: number };

export function ReviewHunkButtons({ index, count, step, partial }: Position & {
  step: HunkStep | null;
  partial?: boolean;
}) {
  if (count < 2) return null;
  const status = 'Hunk ' + (index + 1) + ' of ' + count + (partial ? ' in this preview' : '');
  function button(forward: boolean) {
    const label = forward ? 'Next hunk' : 'Previous hunk';
    const shortcut = forward ? 'Shift+]' : 'Shift+[';
    const Icon = forward ? ChevronDown : ChevronUp;
    return <button type="button" className="icon-button" aria-label={label}
      aria-keyshortcuts={shortcut} title={label + ' · ' + shortcut} disabled={!step}
      onMouseDown={event => {
        if (event.button === 0 && event.currentTarget.ownerDocument.getSelection()?.isCollapsed === false) event.preventDefault();
      }}
      onKeyDown={event => {
        if ((event.key === 'Enter' || event.key === ' ') && (event.repeat || event.nativeEvent.isComposing ||
            event.keyCode === 229 || event.shiftKey || event.altKey || event.metaKey || event.ctrlKey)) event.preventDefault();
      }}
      onClick={event => {
        if (!event.defaultPrevented && !event.shiftKey && !event.altKey && !event.metaKey && !event.ctrlKey) step?.(forward);
      }}>
      <Icon size={14} aria-hidden />
    </button>;
  }
  return <span className="review-hunk-steps" data-review-hunks data-quote-ignore
    role="group" aria-label="Hunk navigation">
    {button(false)}
    <span className="tabular" role="status" title={status} aria-label={status}>{index + 1}/{count}</span>
    {button(true)}
  </span>;
}

/** Use only the current file's rendered headers, never patch-like text in
 * comments, raw fallback output or a previous disclosure. */
export function ReviewHunks({ file, diff, pane, step, disabled, partial, onChoose }: {
  file: object;
  diff: string;
  pane: RefObject<HTMLElement | null>;
  step: RefObject<HunkStep | null>;
  onChoose?: (choice?: HunkChoice) => void;
  disabled: boolean;
  partial: boolean;
}) {
  const slot = useRef<HTMLSpanElement>(null);
  // Temporarily opening Find or selecting code must not reset the active
  // hunk, especially when several fit on screen without scrolling.
  const blocked = useRef(disabled);
  useLayoutEffect(() => { blocked.current = disabled; }, [disabled]);
  const [position, setPosition] = useState<Position>({ index: 0, count: 0 });
  useLayoutEffect(() => {
    const body = slot.current?.closest<HTMLElement>('.review-diff-pane');
    const files = body?.querySelectorAll(':scope > .review-diff > .diff-view > .diff-file');
    const heads = files?.length === 1
      ? Array.from(files[0].querySelectorAll<HTMLElement>(':scope > .diff-hunk > .diff-hunk-head')) : [];
    if (!body || heads.length < 2) {
      setPosition(previous => previous.count ? { index: 0, count: 0 } : previous);
      return;
    }

    let index = -1;
    let chosen = false;
    let landed: { frame: HTMLElement; top: number } | undefined;
    function select(next: number) {
      if (next === index) return;
      heads[index]?.removeAttribute('data-review-hunk-current');
      index = next;
      heads[next].setAttribute('data-review-hunk-current', 'true');
      setPosition({ index, count: heads.length });
    }
    const follow = () => {
      const area = hunkViewport(body);
      if (!area || !body.contains(heads[0])) return;
      // A short last hunk can be visible without reaching the top. Keep
      // the explicit selection until the user actually scrolls vertically.
      if (landed?.frame === area.frame && Math.abs(landed.top - area.frame.scrollTop) < 1) return;
      landed = undefined;
      const visible = visibleHunk(heads, area.top);
      if (chosen && visible !== index) {
        chosen = false;
        onChoose?.();
      }
      select(visible);
    };
    const move: HunkStep = forward => {
      if (blocked.current || step.current !== move || pane.current !== body || !canStepReview(body)) return false;
      follow();
      const area = hunkViewport(body);
      const next = (index + heads.length + (forward ? 1 : -1)) % heads.length;
      if (!area || index < 0 || !body.contains(heads[next])) return false;
      area.frame.scrollTop += (heads[next].getBoundingClientRect().top - area.top) / area.scale;
      landed = { frame: area.frame, top: area.frame.scrollTop };
      select(next);
      // Only a deliberate step can retarget Open. Scrolling, automatic
      // focus and Find may move the counter without choosing a source line.
      chosen = true;
      onChoose?.({ index: next, count: heads.length, header: heads[next].textContent ?? '' });
      return true;
    };
    follow();
    const panel = body.closest('.review-panel');
    body.addEventListener('scroll', follow, { passive: true });
    panel?.addEventListener('scroll', follow, { passive: true });
    step.current = move;
    return () => {
      if (step.current === move) step.current = null;
      heads[index]?.removeAttribute('data-review-hunk-current');
      body.removeEventListener('scroll', follow);
      panel?.removeEventListener('scroll', follow);
    };
  }, [file, diff, pane, step, onChoose]);

  return <span ref={slot} className="review-hunk-slot">
    <ReviewHunkButtons {...position} partial={partial} step={disabled ? null : forward => step.current?.(forward) ?? false} />
  </span>;
}
