import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { List, MoveHorizontal, X } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import { useWindowVisible } from '../lib/visibility';
import {
  jumpToReaderHeading, readerHeadings, rememberReadingPoint, type ReaderHeading,
} from '../lib/readerOutline';

interface Options {
  file: WorkspaceFileContent | null;
  current: () => HTMLElement | null;
  watch?: number;
  scope: string;
  blocked: boolean;
  finding: boolean;
}

interface Contents {
  owner: object;
  root: HTMLElement;
  index: ReturnType<typeof readerHeadings>;
}

/** Reuse the file outline's keyboard and visual conventions without asking
 * a language server to read anything. Only index on an explicit open. */
export function useReaderOutline({ file, current, watch, scope, blocked, finding }: Options) {
  const owner = useMemo(() => file ? {} : null, [file, watch, scope]);
  const visible = useWindowVisible();
  const [contents, setContents] = useState<Contents | null>(null);
  const [wide, setWide] = useState(false);
  const [query, setQuery] = useState('');
  const [cursor, setCursor] = useState(0);
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const pressed = useRef<object | null>(null);
  const resize = useRef<{ root: HTMLElement; restore?: () => void } | null>(null);
  const available = !!owner && !blocked && !finding && visible;
  const root = available && contents?.owner === owner ? contents.root : null;
  const rows = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!root || !contents) return [];
    return needle ? contents.index.rows.filter(row =>
      '#' + row.number === needle || row.label.toLowerCase().includes(needle)) : contents.index.rows;
  }, [contents, query, root]);
  const selected = Math.min(cursor, Math.max(0, rows.length - 1));

  function close(restore = false) {
    pressed.current = null;
    setContents(null);
    setQuery('');
    setCursor(0);
    if (restore && root && current() === root) trigger.current?.focus({ preventScroll: true });
  }
  function choose(row: ReaderHeading) {
    if (!root || current() !== root) return;
    close(!jumpToReaderHeading(root, row));
  }

  useLayoutEffect(() => {
    if (contents && (!root || current() !== root)) close();
    const change = resize.current;
    resize.current = null;
    if (change && change.root === current()) change.restore?.();
  });
  useLayoutEffect(() => {
    if (!root || current() !== root) return;
    input.current?.focus({ preventScroll: true });
    function outside(event: Event) {
      if (!(event.target instanceof Node) || panel.current?.contains(event.target) ||
          trigger.current?.contains(event.target)) return;
      close();
    }
    // Late syntax or math can replace a Markdown segment even when the
    // file is unchanged. A pointer press must still own its original row.
    let frame = 0;
    const observer = new MutationObserver(() => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        const index = readerHeadings(root);
        setContents(value => {
          if (value?.root !== root) return value;
          const before = value.index;
          if (index.truncated === before.truncated && index.rows.length === before.rows.length &&
              index.rows.every((row, i) => row.element === before.rows[i].element && row.label === before.rows[i].label)) {
            return value;
          }
          return { ...value, index };
        });
      });
    });
    observer.observe(root, { childList: true, subtree: true, characterData: true });
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('focusin', outside, true);
    return () => {
      observer.disconnect();
      if (frame) cancelAnimationFrame(frame);
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('focusin', outside, true);
    };
  }, [root]);
  useLayoutEffect(() => {
    if (root) panel.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [root, query, selected]);

  return {
    wide: !!file && wide,
    escape(event: KeyboardEvent) {
      if (!root || event.key !== 'Escape') return false;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) close(true);
      return true;
    },
    buttons: owner && (
      <>
        <button type="button" className="icon-button file-outline-toggle reader-contents" ref={trigger}
          disabled={!available} aria-label="Document headings" title="Document headings" aria-expanded={!!root}
          aria-controls={root ? id : undefined} onPointerDown={() => { pressed.current = owner; }}
          onPointerCancel={() => { pressed.current = null; }}
          onClick={event => {
            if (event.detail && pressed.current !== owner) return;
            if (root) return close(true);
            const region = current();
            if (!available || !region) return;
            setContents({ owner, root: region, index: readerHeadings(region) });
          }}>
          <List size={14} aria-hidden="true" />
        </button>
        <button type="button" className="icon-button reader-width" disabled={blocked || !visible}
          aria-label="Full width" title={wide ? 'Use reading width' : 'Full width'} aria-pressed={wide}
          onMouseDown={event => event.preventDefault()}
          onPointerDown={() => { pressed.current = owner; }} onPointerCancel={() => { pressed.current = null; }}
          onKeyDown={event => {
            if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
          }}
          onClick={event => {
            if (event.detail && pressed.current !== owner) return;
            const region = current();
            if (blocked || !visible || !region) return;
            resize.current = { root: region, restore: rememberReadingPoint(region) };
            setWide(value => !value);
          }}>
          <MoveHorizontal size={14} aria-hidden="true" />
        </button>
      </>
    ),
    panel: root && contents && (
      <div ref={panel} id={id} className="file-outline reader-outline" role="region" aria-label="Document headings">
        <div className="file-outline-head">
          <input ref={input} className="find-input" type="text" aria-label="Filter headings"
            placeholder="Filter headings or #number" autoComplete="off" spellCheck={false} maxLength={192}
            role="combobox" aria-expanded="true" aria-controls={id + '-list'} aria-autocomplete="list"
            aria-activedescendant={rows[selected] ? id + '-' + selected : undefined} value={query}
            onChange={event => { setQuery(event.target.value); setCursor(0); }}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing || event.keyCode === 229 || event.defaultPrevented ||
                  event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !rows.length) return;
              if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                setCursor((selected + (event.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length);
              } else if (!query && (event.key === 'Home' || event.key === 'End')) {
                setCursor(event.key === 'Home' ? 0 : rows.length - 1);
              } else if (event.key === 'PageDown' || event.key === 'PageUp') {
                setCursor(Math.max(0, Math.min(rows.length - 1, selected + (event.key === 'PageDown' ? 8 : -8))));
              } else if (event.key === 'Enter') {
                if (!event.repeat) choose(rows[selected]);
              } else return;
              event.preventDefault();
              event.stopPropagation();
            }} />
          <button type="button" className="icon-button" aria-label="Close document headings"
            title="Close document headings" onClick={() => close(true)}><X size={14} aria-hidden="true" /></button>
        </div>
        <div role="status">
          {rows.length ? rows.length + (rows.length === 1 ? ' heading' : ' headings') :
            contents.index.rows.length ? 'No matching headings.' : 'No headings found.'}
          {contents.index.truncated && ' Some headings were omitted.'}
        </div>
        <div id={id + '-list'} role="listbox" aria-label="Headings">
          {rows.map((row, index) => (
            <div key={index} id={id + '-' + index} role="option" aria-selected={selected === index}
              onPointerDown={() => { pressed.current = row; }} onPointerCancel={() => { pressed.current = null; }}
              onMouseDown={event => event.preventDefault()}
              onClick={event => { if (!event.detail || pressed.current === row) choose(row); }}>
              <small>H{row.level}</small>
              <bdi dir="auto" style={{ paddingInlineStart: 7 * (row.level - 1) }}>{row.label}</bdi>
              <span>#{row.number}</span>
            </div>
          ))}
        </div>
      </div>
    ),
  };
}
