import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ChevronDown, ChevronUp, Search, X } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import { splitFileLines } from '../lib/files';
import { searchFile, type FileFindPosition } from '../lib/fileSearch';
import { stepFindIndex } from '../lib/find';
import {
  ariaKeyshortcuts, detectMacPlatform, effectiveKeymap, fixedShortcutLabel, formatChord,
  matchesFixedFindNext, matchesFixedFindPrevious, resolveKeymapAction,
} from '../lib/keymap';
import type { FileTabControls } from './FileTabsBar';

/** One source document owns its query. Refreshing that document restarts at
 * the first occurrence. Closing, changing tabs or leaving Source discards it. */
export function useFileFind(file: WorkspaceFileContent | null, tabs?: FileTabControls) {
  const isMac = tabs?.isMac ?? detectMacPlatform();
  const bindings = useMemo(() => effectiveKeymap(tabs?.overrides ?? {}, isMac), [tabs?.overrides, isMac]);
  const shortcut = bindings.bindings.findInSession;
  const trigger = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const restore = useRef<HTMLElement | null>(null);
  const [search, setSearch] = useState<{ path: string; query: string } | null>(null);
  const open = !!file && search?.path === file.path;
  const query = open ? search.query : '';
  const content = file?.content;
  const hits = useMemo(() => query && content !== undefined
    ? searchFile(splitFileLines(content), query) : null, [content, query]);
  const [cursor, setCursor] = useState<FileFindPosition | null>(null);
  const current = cursor?.hits === hits ? cursor.current : 0;
  const position = useMemo(() => hits?.count ? { hits, current } : null, [hits, current]);

  useLayoutEffect(() => {
    if (!open) {
      restore.current = null;
      setSearch(null);
      setCursor(null);
      return;
    }
    input.current?.focus({ preventScroll: true });
  }, [open]);

  function focus() {
    if (!file) return;
    if (open) {
      input.current?.focus({ preventScroll: true });
      input.current?.select();
      return;
    }
    const active = document.activeElement;
    restore.current = active instanceof HTMLElement && trigger.current?.closest('.file-viewer-panel')?.contains(active)
      ? active : trigger.current;
    setSearch({ path: file.path, query: '' });
  }
  function close() {
    setSearch(null);
    const anchor = restore.current;
    (anchor?.isConnected ? anchor : trigger.current)?.focus({ preventScroll: true });
  }
  function step(delta: -1 | 1) {
    if (!hits?.count) return;
    setCursor((prev) => ({
      hits,
      current: stepFindIndex(prev?.hits === hits ? prev.current : 0, hits.count, delta),
    }));
  }
  // Called by the viewer's existing capture handler after IME, overlays and
  // editable tab shortcuts. A second Escape may close the viewer normally.
  function handleKey(event: KeyboardEvent) {
    if (!file) return false;
    if (resolveKeymapAction(event, bindings) === 'findInSession') focus();
    else if (!open) return false;
    else if (event.key === 'Escape') close();
    else if (matchesFixedFindNext(event, isMac)) step(1);
    else if (matchesFixedFindPrevious(event, isMac)) step(-1);
    else return false;
    event.preventDefault();
    event.stopPropagation();
    return true;
  }
  return {
    available: !!file, trigger, open, input, isMac, query, current, position, handleKey, close, step,
    total: hits?.count ?? 0,
    shortcut: shortcut[0] ? formatChord(shortcut[0], isMac) : '',
    ariaShortcut: ariaKeyshortcuts(shortcut, isMac),
    toggle: open ? close : focus,
    change(query: string) {
      setSearch((previous) => previous && { ...previous, query });
      setCursor(null);
    },
  };
}

type FileFind = ReturnType<typeof useFileFind>;

export function FileFindButton({ find }: { find: FileFind }) {
  if (!find.available) return null;
  return (
    <button type="button" ref={find.trigger} className="icon-button file-find-toggle"
      aria-label="Find in file" aria-expanded={find.open} aria-keyshortcuts={find.ariaShortcut}
      title={'Find in file' + (find.shortcut ? ' (' + find.shortcut + ')' : '')}
      onClick={find.toggle}>
      <Search size={14} aria-hidden="true" />
    </button>
  );
}

export function FileFindBar({ find }: { find: FileFind }) {
  if (!find.open) return null;
  const { input, query, current, total, isMac } = find;
  return (
    <div className="find-bar file-find-bar" role="search" aria-label="Find in file">
      <Search size={14} className="find-bar-icon" aria-hidden="true" />
      <input type="text" ref={input} className="find-input" aria-label="Find in file" placeholder="Find in file"
        spellCheck={false} autoComplete="off" autoCapitalize="none" autoCorrect="off"
        value={query} onChange={(event) => find.change(event.target.value)}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing || event.keyCode === 229 || event.key !== 'Enter' ||
              event.altKey || event.metaKey || event.ctrlKey) return;
          event.preventDefault();
          event.stopPropagation();
          find.step(event.shiftKey ? -1 : 1);
        }} />
      <span className={'find-status' + (query && !total ? ' is-empty' : '')}
        role="status" aria-live="polite" aria-atomic="true">
        {!query ? 'Type to search' : total ? (current + 1) + ' of ' + total : 'No matches'}
      </span>
      <span className="find-actions">
        <button type="button" className="find-button" aria-label="Previous match"
          title={'Previous match (' + fixedShortcutLabel('findPrevious', isMac) + ' / Shift+Enter)'}
          onClick={() => find.step(-1)} disabled={!total}>
          <ChevronUp size={14} aria-hidden="true" />
        </button>
        <button type="button" className="find-button" aria-label="Next match"
          title={'Next match (' + fixedShortcutLabel('findNext', isMac) + ' / Enter)'}
          onClick={() => find.step(1)} disabled={!total}>
          <ChevronDown size={14} aria-hidden="true" />
        </button>
        <button type="button" className="find-button find-close" aria-label="Close file search"
          title="Close file search (Esc)" onClick={find.close}>
          <X size={14} aria-hidden="true" />
        </button>
      </span>
    </div>
  );
}
