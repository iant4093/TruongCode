import { useRef, useState, type ReactNode, type RefObject } from 'react';
import { Check } from 'lucide-react';
import { previewIndex } from '../lib/findMatchNumber';

interface Target {
  owner: symbol;
  current: number;
  total: number;
  input: RefObject<HTMLInputElement | null>;
  jump: (index: number) => boolean;
}

interface Props extends Target {
  query: string;
  prompt?: string;
  title?: string;
  children?: ReactNode;
}

/** Keep the live announcement on the committed hit while a number is
 * being edited. Blurring never navigates or applies a partially typed value. */
export function FindPositionInput({ query, prompt, title, children, ...target }: Props) {
  const { current, total } = target;
  return (
    <span className="find-jump-control">
      {total > 1 && <MatchNumber {...target} />}
      <span className={'find-status' + (query && !total ? ' is-empty' : '')}
        role="status" aria-live="polite" aria-atomic="true" title={title}>
        {!query ? prompt : total
          ? <><span className={total > 1 ? 'sr-only' : undefined}>{current + 1}</span> of {total}</>
          : 'No matches'}
        {children}
      </span>
    </span>
  );
}

function MatchNumber({ owner, current, total, input, jump }: Target) {
  const field = useRef<HTMLInputElement>(null);
  const composing = useRef<symbol | null>(null);
  const [edit, setEdit] = useState<{ owner: symbol; value: string } | null>(null);
  const pressed = useRef<typeof edit>(null);
  const changed = edit !== null && edit.owner !== owner;
  const value = changed ? '' : edit?.value ?? String(current + 1);
  const index = previewIndex(value, total);
  const hint = changed ? 'Results changed. Press Escape, then Tab to enter another number.'
    : 'Type a match number from 1 to ' + total + '. Enter jumps to the match. Escape returns to search.';

  function commit() {
    if (composing.current || changed || index === null || !field.current?.isConnected ||
        field.current.value !== value || !input.current?.isConnected || !jump(index)) return;
    setEdit(null);
    field.current.select();
  }

  return (
    <>
      <input type="text" ref={field} className="find-preview-number" inputMode="numeric" maxLength={17}
        autoComplete="off" spellCheck={false} aria-label="Go to match number"
        aria-description={hint} title={hint} readOnly={changed} aria-invalid={index === null}
        style={{ width: changed ? '9ch' : 'calc(' + Math.max(2, String(total).length) + 'ch + 12px)' }}
        value={value} placeholder={changed ? 'Updated' : undefined}
        onFocus={event => event.currentTarget.select()}
        onMouseDown={event => {
          if (event.button === 0 && event.currentTarget !== document.activeElement) {
            event.preventDefault();
            event.currentTarget.focus({ preventScroll: true });
          }
        }}
        onChange={event => {
          if (!changed) setEdit({ owner: composing.current ?? owner, value: event.currentTarget.value });
        }}
        onPaste={event => {
          // A single-line field would silently turn two lines of digits into
          // a different, potentially valid number.
          if (!/^[0-9]{1,16}$/.test(event.clipboardData.getData('text/plain'))) {
            event.preventDefault();
            if (!changed) setEdit({ owner, value: '' });
          }
        }}
        onCompositionStart={() => { composing.current = owner; }}
        onCompositionEnd={() => { composing.current = null; }}
        onBlur={() => { pressed.current = null; composing.current = null; setEdit(null); }}
        onKeyDown={event => {
          if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229 ||
              event.getModifierState('AltGraph')) {
            event.stopPropagation();
            return;
          }
          if (event.key !== 'Enter' && event.key !== 'Escape') return;
          event.preventDefault();
          event.stopPropagation();
          if (event.repeat || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
          if (event.key === 'Enter') commit();
          else input.current?.focus({ preventScroll: true });
        }} />
      {edit && !changed && (
        <button type="button" className="find-button" aria-label="Jump to match" title="Jump to match (Enter)"
          tabIndex={-1} disabled={index === null} onMouseDown={event => event.preventDefault()}
          onPointerDown={() => { pressed.current = edit; }}
          onClick={event => {
            if (!event.detail || pressed.current === edit) commit();
            pressed.current = null;
          }}>
          <Check size={14} aria-hidden="true" />
        </button>
      )}
    </>
  );
}
