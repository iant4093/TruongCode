import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { Keyboard, Search, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import { formatChord } from '../lib/keymap';
import { shortcutSearchKey, type ShortcutFilter } from '../lib/keymapSearch';

export const SHORTCUT_SEARCH_TIMEOUT = 12_000;

interface ShortcutsFilterProps {
  field: RefObject<HTMLInputElement | null>;
  isMac: boolean;
  disabled: boolean;
  query: ShortcutFilter;
  count: number;
  sequences?: readonly string[];
  onFilter: (query: ShortcutFilter) => void;
}

/** Capture belongs only to the focused field. The editor has a separate
 * recorder. Looking up a shortcut cannot call any keymap update function. */
export function ShortcutsFilter({ field, isMac, disabled, query, count, onFilter, sequences }: ShortcutsFilterProps) {
  const [armed, setArmed] = useState(false);
  const [notice, setNotice] = useState('');
  const [prefix, setPrefix] = useState('');
  const statusId = useId();
  // A held key can repeat after a search has completed.
  // Keep only a flag until release, never the sequence of key events.
  const consumed = useRef(false);
  const value = 'chord' in query ? formatChord(query.chord, isMac) : query.text;

  useEffect(() => {
    if (!armed) return;
    function cancel() {
      setArmed(false);
    }
    const timeout = window.setTimeout(cancel, SHORTCUT_SEARCH_TIMEOUT);
    window.addEventListener('blur', cancel);
    document.addEventListener('visibilitychange', cancel);
    return () => {
      window.clearTimeout(timeout);
      window.removeEventListener('blur', cancel);
      document.removeEventListener('visibilitychange', cancel);
    };
  }, [armed, prefix]);

  useEffect(() => {
    if (disabled) setArmed(false);
  }, [disabled]);

  useLayoutEffect(() => {
    if ('chord' in query && field.current === document.activeElement) field.current?.select();
  }, [query, field]);

  function clear() {
    setArmed(false);
    setNotice('');
    onFilter({ text: '' });
    field.current?.focus();
  }

  function handleKey(event: KeyboardEvent<HTMLInputElement>) {
    if (disabled || event.defaultPrevented || event.target !== field.current ||
        event.currentTarget !== document.activeElement || document.querySelector('[aria-modal="true"]')) {
      setArmed(false);
      return;
    }
    if (!armed && !(consumed.current && event.repeat)) {
      consumed.current = false;
      if (event.key === 'Escape' && value && !event.nativeEvent.isComposing && event.nativeEvent.keyCode !== 229) {
        event.preventDefault();
        event.stopPropagation();
        clear();
      }
      return;
    }
    // Never let the app-level listener dispatch the key being looked up.
    event.stopPropagation();
    const result = shortcutSearchKey({
      key: event.key, code: event.code, ctrlKey: event.ctrlKey, shiftKey: event.shiftKey,
      altKey: event.altKey, metaKey: event.metaKey, repeat: event.repeat,
      isComposing: event.nativeEvent.isComposing, keyCode: event.nativeEvent.keyCode,
      altGraph: event.getModifierState('AltGraph'),
    }, isMac);
    if (result.kind === 'pass') {
      consumed.current = false;
      setArmed(false);
      return;
    }
    if (result.kind === 'wait' && !event.repeat) return;
    consumed.current = true;
    event.preventDefault();
    if (result.kind === 'wait') return;
    if (result.kind === 'unsupported') {
      setNotice('Press a shortcut with a modifier or a function key. Esc cancels.');
      return;
    }
    if (prefix && result.kind === 'clear' && prefix.includes(' ')) {
      const previous = prefix.slice(0, prefix.lastIndexOf(' '));
      setPrefix(previous);
      onFilter({ chord: previous });
      return;
    }
    if (result.kind === 'found' && !(prefix && result.chord === 'Enter')) {
      const chord = prefix ? prefix + ' ' + result.chord : result.chord;
      onFilter({ chord });
      if (sequences?.some(sequence => sequence.startsWith(chord + ' '))) {
        setPrefix(chord);
        setNotice('Press the next key or Enter to finish. Esc clears the search.');
        return;
      }
    }
    setArmed(false);
    if (result.kind === 'clear' || (prefix && result.kind === 'cancel')) clear();
  }

  return (
    <div className="shortcut-filter">
      <div className="search-field shortcut-filter-box" onMouseDown={focusFilterField}>
        <Search size={14} className="search-field-icon" aria-hidden="true" />
        <input
          ref={field}
          type="search"
          className="search-field-input"
          aria-label="Filter keyboard shortcuts"
          aria-describedby={statusId}
          autoComplete="off"
          spellCheck={false}
          disabled={disabled}
          maxLength={96}
          readOnly={armed}
          placeholder={armed ? 'Press a shortcut…' : 'Filter by action or shortcut'}
          value={armed && !prefix ? '' : value}
          onBlur={() => { consumed.current = false; setArmed(false); }}
          onKeyUp={() => { consumed.current = false; }}
          onPointerDown={() => setArmed(false)}
          onCompositionStart={() => setArmed(false)}
          onKeyDown={handleKey}
          onChange={(event) => {
            if (!armed) onFilter({ text: event.currentTarget.value });
          }}
        />
        {!armed && value && (
          <button type="button" className="search-field-clear" aria-label="Clear shortcut filter"
            disabled={disabled} onClick={clear}>
            <X size={13} aria-hidden="true" />
          </button>
        )}
        <button
          type="button"
          className="button shortcut-filter-capture"
          aria-pressed={armed}
          aria-label="Find by key"
          title={armed ? 'Cancel key lookup' : 'Press a shortcut to find its action'}
          disabled={disabled}
          onMouseDown={(event) => { if (armed) event.preventDefault(); }}
          onClick={() => {
            field.current?.focus();
            setNotice('');
            setPrefix('');
            setArmed(!armed && field.current === document.activeElement);
          }}
        >
          <Keyboard size={13} aria-hidden="true" />
          <span>Find by key</span>
        </button>
      </div>
      <span className="shortcut-filter-count" role="status" id={statusId}>
        {armed ? notice || 'Press a shortcut to find its action. Esc cancels.' :
          count > 0 ? count + (count === 1 ? ' shortcut' : ' shortcuts') : 'No shortcuts match'}
      </span>
    </div>
  );
}
