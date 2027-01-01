import { useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { Hash, X } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import { requestedSnapshotLine, snapshotLine, snapshotLineCount } from '../lib/fileSnapshot';
import { matchesFixedFindNext, matchesFixedFindPrevious } from '../lib/keymap';
import { completeSourceLines, requestedSourceLine, visibleSourceLine } from '../lib/sourceRanges';
import type { useFileFind } from './FileFindBar';
import type { OutlineJump } from './FileOutline';

interface LineOptions {
  panel: RefObject<HTMLElement | null>;
  owner: object;
  file: WorkspaceFileContent | null;
  snapshot?: boolean;
  blocked?: boolean;
  current: () => boolean;
  find: Pick<ReturnType<typeof useFileFind>, 'open' | 'isMac' | 'dismiss'>;
  jump: (destination: OutlineJump) => void;
}

/** This field belongs to one mounted read. Switching tabs, refreshing,
 * opening Find or yielding the viewer retires the old number. */
export function useSourceLineJump({ panel, owner, file, snapshot, blocked, current, find, jump }: LineOptions) {
  const [entry, setEntry] = useState<{ owner: object; value: string; total: number }>();
  const trigger = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const editing = !!file && !blocked && !find.open && entry?.owner === owner;
  const target = editing ? (snapshot ? requestedSnapshotLine : requestedSourceLine)(entry.value, entry.total) : null;
  useLayoutEffect(() => {
    if (!editing) {
      composing.current = false;
      setEntry(undefined);
      return;
    }
    if (!current()) return;
    input.current?.focus({ preventScroll: true });
    input.current?.select();
  }, [editing, owner]);

  function cancel() {
    if (!current()) return;
    setEntry(undefined);
    trigger.current?.focus({ preventScroll: true });
  }
  function toggle() {
    if (!file || blocked || !panel.current || !current()) return;
    if (editing) return cancel();
    const total = snapshot ? snapshotLineCount(file.content) : completeSourceLines(file.content, file.truncated);
    const line = snapshot ? snapshotLine(panel.current) :
      visibleSourceLine(panel.current.querySelector('.file-viewer-code'), total);
    if (line === null) return;
    find.dismiss();
    setEntry({ owner, value: String(line), total });
  }
  function go() {
    if (!file || !editing || target === null || composing.current || !current()) return;
    setEntry(undefined);
    jump({ file, line: target, column: 1, current, clearSelection: true, rememberLine: !snapshot });
  }
  function handleKey(event: KeyboardEvent) {
    if (!editing) return false;
    if (composing.current || event.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) return true;
    if (event.key !== 'Escape' && !matchesFixedFindNext(event, find.isMac) &&
        !matchesFixedFindPrevious(event, find.isMac)) return false;
    event.preventDefault();
    event.stopPropagation();
    if (event.key === 'Escape' && !event.repeat && !event.shiftKey && !event.ctrlKey && !event.metaKey &&
        !event.altKey && event.target === document.activeElement) cancel();
    return true;
  }

  return {
    editing, handleKey,
    button: file && <button type="button" className="icon-button source-line-toggle" ref={trigger}
      aria-label="Go to line" title="Go to line" aria-expanded={editing}
      disabled={blocked || (file.truncated && !file.content.includes('\n'))}
      onClick={toggle}><Hash size={15} aria-hidden="true" /></button>,
    field: editing && <div className="source-line-jump" role="group" aria-label="Go to source line">
      <label>Line
        <input ref={input} type="text" inputMode="numeric" spellCheck={false} autoComplete="off"
          aria-label="Source line" aria-invalid={target === null} aria-description={'Enter a line from 1 to ' + entry.total}
          value={entry.value} onChange={event => {
            const value = event.target.value;
            setEntry({ ...entry, value: value.length <= 16 ? value : '' });
          }}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onBlur={() => { composing.current = false; }}
          onPaste={event => {
            const text = event.clipboardData.getData('text/plain');
            if (text.length > Math.max(4, String(entry.total).length) || !/^[0-9]+$/.test(text)) {
              event.preventDefault();
              setEntry({ ...entry, value: '' });
            }
          }}
          onKeyDown={event => {
            if (event.nativeEvent.isComposing || event.keyCode === 229 || composing.current ||
                event.getModifierState('AltGraph')) { event.stopPropagation(); return; }
            if (event.key !== 'Enter') return;
            event.preventDefault();
            event.stopPropagation();
            if (event.target === document.activeElement && !event.repeat && !event.shiftKey &&
                !event.ctrlKey && !event.metaKey && !event.altKey) go();
          }} />
      </label>
      <span>of {entry.total}</span>
      <button type="button" className="button button-quiet" disabled={target === null} onClick={go}>Go</button>
      <button type="button" className="icon-button" aria-label="Cancel line jump" onClick={cancel}>
        <X size={14} aria-hidden="true" /></button>
    </div>,
  };
}
