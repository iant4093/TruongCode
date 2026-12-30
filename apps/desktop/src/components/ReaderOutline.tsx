import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { List, MoveHorizontal, X } from 'lucide-react';
import type { WorkspaceFileContent } from '../contract';
import { useWindowVisible } from '../lib/visibility';
import { savedReaderWidth, saveReaderWidth } from '../lib/readerWidth';
import type { MarkdownFindPosition } from '../lib/markdownFindLayout';
import { useOutlineSelection } from '../hooks/useOutlineSelection';
import {
  jumpToReaderHeading, readerHeadings, rememberReadingPoint, sameReaderHeading, type ReaderHeading,
} from '../lib/readerOutline';

interface Options {
  file: WorkspaceFileContent | null;
  current: () => HTMLElement | null;
  watch?: number;
  scope: string;
  blocked: boolean;
  finding: boolean;
  match: MarkdownFindPosition | null;
}

interface Contents {
  owner: object;
  root: HTMLElement;
  index: ReturnType<typeof readerHeadings>;
}

/** Reuse the file outline's keyboard and visual conventions without asking
 * a language server to read anything. Only index on an explicit open. */
export function useReaderOutline({ file, current, watch, scope, blocked, finding, match }: Options) {
  const owner = useMemo(() => file ? {} : null, [file, watch, scope]);
  const visible = useWindowVisible();
  const [contents, setContents] = useState<Contents | null>(null);
  const [choice, setChoice] = useState<boolean>();
  const wide = useMemo(() => !!owner && (choice ?? savedReaderWidth()), [owner, choice]);
  const [query, setQuery] = useState('');
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const pressed = useRef<object | null>(null);
  // A toolbar button may survive a replacement or a prompt interruption
  // between a pointer/Space press and the eventual native click.
  const widthAction = useMemo(() => owner && !blocked && visible ? {} : null, [owner, blocked, visible]);
  const widthPress = useRef<{ action: object | null; pointer: boolean } | null>(null);
  const resize = useRef<{ root: HTMLElement; restore?: () => void } | null>(null);
  const available = !!owner && !blocked && !finding && visible;
  const root = available && contents?.owner === owner ? contents.root : null;
  function filtered(value: string) {
    const needle = value.trim().toLowerCase();
    if (!root || !contents) return [];
    return needle ? contents.index.rows.filter(row =>
      '#' + row.number === needle || row.label.toLowerCase().includes(needle)) : contents.index.rows;
  }
  const rows = useMemo(() => filtered(query), [contents, query, root]);
  const selection = useOutlineSelection(!!root, panel, rows, query, choose);
  const selected = selection.selected;

  function close(restore = false) {
    pressed.current = null;
    setContents(null);
    setQuery('');
    if (restore && root && current() === root) trigger.current?.focus({ preventScroll: true });
  }
  function choose(row: ReaderHeading) {
    if (!root || current() !== root || !rows.includes(row)) return;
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
          // A late render in a different section need not erase the user's
          // cursor. Reuse only an unchanged heading at the same position.
          const rows = index.rows.map((row, i) => sameReaderHeading(before.rows[i], row) ? before.rows[i] : row);
          if (index.truncated === before.truncated && rows.length === before.rows.length &&
              rows.every((row, i) => row === before.rows[i])) return value;
          return { ...value, index: { ...index, rows } };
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

  return {
    wide,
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
          onPointerDown={event => {
            widthPress.current = event.button === 0 ? { action: widthAction, pointer: true } : null;
          }}
          onPointerCancel={() => { widthPress.current = null; }}
          onKeyDown={event => {
            if (event.key !== 'Enter' && event.key !== ' ') return;
            if (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229) {
              event.preventDefault();
              return;
            }
            widthPress.current = { action: widthAction, pointer: false };
          }}
          onClick={event => {
            const press = widthPress.current;
            widthPress.current = null;
            if (!widthAction || (event.detail && !press?.pointer) || (press && press.action !== widthAction)) return;
            const region = current();
            if (!region) return;
            resize.current = { root: region, restore: rememberReadingPoint(region, match) };
            const next = !wide;
            setChoice(next);
            saveReaderWidth(next);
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
            onChange={event => {
              const value = event.target.value;
              selection.refine(() => filtered(value));
              setQuery(value);
            }}
            {...selection.field} />
          <button type="button" className="icon-button" aria-label="Close document headings"
            title="Close document headings" onClick={() => close(true)}><X size={14} aria-hidden="true" /></button>
        </div>
        <div role="status">
          {rows.length ? rows.length + (rows.length === 1 ? ' heading' : ' headings') :
            contents.index.rows.length ? 'No matching headings.' : 'No headings found.'}
          {contents.index.truncated && ' Some headings were omitted.'}
        </div>
        <div id={id + '-list'} role="listbox" aria-label="Headings" ref={selection.list}>
          {rows.map((row, index) => (
            <div key={index} id={id + '-' + index} role="option" {...selection.option(index)}>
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
