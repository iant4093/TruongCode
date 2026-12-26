import { ChevronDown, ChevronRight, Folder, FolderOpen } from 'lucide-react';
import {
  useLayoutEffect, useMemo, useRef, useState, type ButtonHTMLAttributes, type KeyboardEvent, type MouseEvent,
  type ReactNode, type RefObject,
} from 'react';
import type { ReviewFile } from '../contract';
import { findScale } from '../lib/findDom';
import { folderRows, revealFolders, type ReviewEntry } from '../lib/reviewFolders';
import { getContextMenuRequest } from './ContextMenu';

export interface FolderFile {
  label: string;
  props: ButtonHTMLAttributes<HTMLButtonElement>;
}

interface Props {
  owner: object;
  files: readonly ReviewFile[];
  selected: ReviewFile | null;
  match: object | undefined;
  list: RefObject<HTMLDivElement | null>;
  pane: RefObject<HTMLDivElement | null>;
  disabled: boolean;
  reading: boolean;
  shortcut: (event: KeyboardEvent) => boolean;
  mention?: (event: KeyboardEvent<HTMLElement>, path: string) => boolean;
  onClickCapture: (event: MouseEvent<HTMLElement>) => void;
  choose: (path: string) => void;
  render: (file: ReviewFile, item: FolderFile) => ReactNode;
}

function rowAt(target: EventTarget) {
  return target instanceof Element ? target.closest<HTMLElement>('[role="treeitem"]') : null;
}

/** Short windows scroll the Review dock as well as the tree. Only adjust
 * this dock vertically, never the workbench or the sliding drawer. */
export function revealReviewTarget(target: Element) {
  const panel = target.closest<HTMLElement>('.review-panel');
  if (!panel || panel.clientHeight >= panel.scrollHeight || !panel.clientHeight) return;
  const bounds = panel.getBoundingClientRect();
  const rect = target.getBoundingClientRect();
  const scale = findScale(panel, bounds);
  if (rect.top < bounds.top) panel.scrollTop += Math.floor((rect.top - bounds.top) / scale);
  else if (rect.bottom > bounds.bottom) panel.scrollTop += Math.ceil((rect.bottom - bounds.bottom) / scale);
}

/** A single tab stop. Folder focus never swaps the underlying diff.
 * Arrows follow visible rows. The regular file controls and code Find can
 * also reveal a file beneath a closed branch. */
export function ReviewFolders({
  owner, files, selected, match, list, pane, disabled, reading, shortcut, mention, onClickCapture, choose, render,
}: Props) {
  const [closed, setClosed] = useState<ReadonlySet<string>>(() => new Set());
  const [cursor, setCursor] = useState<string | null>(() => selected && 'file:' + selected.path);
  const rows = useMemo(() => folderRows(files, closed), [files, closed]);
  const press = useRef<{ row: HTMLElement; scroll: number } | null>(null);
  const index = Math.max(0, rows.findIndex(item => item.key === cursor));
  const active = rows[index];
  const id = (i: number) => 'review-tree-' + i;
  const canMention = !!mention && !!active.file && active.file.status !== 'deleted' && !disabled;

  useLayoutEffect(() => {
    setClosed(new Set());
  }, [owner]);
  useLayoutEffect(() => {
    if (selected) setClosed(current => revealFolders(current, selected.path));
    setCursor(selected ? 'file:' + selected.path : null);
  }, [owner, selected, match]);
  useLayoutEffect(() => {
    const tree = list.current;
    const row = tree?.children[index];
    if (!tree || !row) return;
    const bounds = tree.getBoundingClientRect();
    const rect = row.getBoundingClientRect();
    const scale = findScale(tree, bounds);
    if (rect.top < bounds.top) tree.scrollTop += Math.floor((rect.top - bounds.top) / scale);
    else if (rect.bottom > bounds.bottom) tree.scrollTop += Math.ceil((rect.bottom - bounds.bottom) / scale);
    if (tree === document.activeElement) revealReviewTarget(tree);
  }, [rows, list, index]);
  useLayoutEffect(() => {
    const tree = list.current;
    const panel = tree?.closest('.review-panel');
    // WebKit leaves focus on the containing dock after a pointer toggle.
    if (tree && (document.activeElement === document.body || document.activeElement === panel ||
        document.activeElement === panel?.querySelector('.review-folder-toggle'))) {
      revealReviewTarget(tree);
    }
  }, [list]);
  useLayoutEffect(() => {
    const clear = () => { press.current = null; };
    window.addEventListener('blur', clear);
    return () => {
      clear();
      window.removeEventListener('blur', clear);
    };
  }, [rows, owner, disabled]);

  function ready() {
    const tree = list.current;
    return !disabled && tree?.isConnected && !tree.closest('[hidden], [inert], [aria-hidden="true"]') &&
      !getContextMenuRequest() && !document.querySelector('[aria-modal="true"], dialog[open]');
  }
  function toggle(item: ReviewEntry) {
    setClosed(current => {
      const next = new Set(current);
      if (item.expanded) next.add(item.path);
      else next.delete(item.path);
      return next;
    });
  }
  function move(item?: ReviewEntry, activate = false) {
    if (!item || !ready()) return;
    list.current?.focus({ preventScroll: true });
    setCursor(item.key);
    if (item.file) {
      if (item.file !== selected || activate) choose(item.file.path);
    } else if (activate) toggle(item);
  }
  function key(event: KeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented || !ready() || event.nativeEvent.isComposing || event.keyCode === 229 ||
        event.altKey || event.ctrlKey || event.metaKey || event.getModifierState('AltGraph') ||
        event.nativeEvent.getModifierState('OS') || event.nativeEvent.getModifierState('Super') ||
        event.nativeEvent.getModifierState('Hyper') ||
        !list.current?.contains(document.activeElement)) return;
    const target = rowAt(event.target);
    const at = target ? rows.findIndex((_, i) => id(i) === target.id) : index;
    const current = rows[at];
    if (!current) return;
    if (event.shiftKey) {
      if (current.file && current.file.status !== 'deleted') mention?.(event, current.path);
      return;
    }
    const key = event.key;
    const activate = key === 'Enter' || key === ' ';
    if (!activate && (reading || shortcut(event) ||
        !['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(key))) return;
    event.preventDefault();
    event.stopPropagation();
    if (activate) {
      if (event.repeat) return;
      move(current, true);
      if (current.file && key === 'Enter') pane.current?.focus({ preventScroll: true });
    } else if (key === 'ArrowUp') move(rows[at - 1]);
    else if (key === 'ArrowDown') move(rows[at + 1]);
    else if (key === 'Home') move(rows[0]);
    else if (key === 'End') move(rows.at(-1));
    else if (key === 'ArrowRight') {
      if (!current.file) move(current.expanded ? rows[at + 1] : current, !current.expanded);
    } else if (current.expanded) move(current, true);
    else move(rows.find(item => item.key === current.parent));
  }

  return <div ref={list} id="review-changed-files" className="review-groups" role="tree"
    aria-label="Changed files by folder" aria-activedescendant={id(index)} aria-disabled={disabled || undefined}
    aria-description={'Left and right fold or expand folders. Enter opens the selected diff.' +
      (canMention ? ' Shift+Enter adds the file path to the prompt.' : '')}
    aria-keyshortcuts={canMention ? 'Shift+Enter' : undefined} data-review-folders tabIndex={0} onKeyDown={key}
    onFocus={event => {
      if (event.target === event.currentTarget) revealReviewTarget(event.currentTarget);
    }}
    onPointerDownCapture={event => {
      const row = rowAt(event.target);
      press.current = ready() && row && !event.button && event.isPrimary && !event.altKey && !event.ctrlKey &&
        !event.metaKey && !event.shiftKey ? { row, scroll: event.currentTarget.scrollTop } : null;
    }}
    onPointerCancel={() => { press.current = null; }}
    onClickCapture={event => {
      const held = press.current;
      press.current = null;
      onClickCapture(event);
      if (event.defaultPrevented || !ready() || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey ||
          event.button || (event.detail && (!held || held.row !== rowAt(event.target) ||
            held.scroll !== event.currentTarget.scrollTop))) {
        event.preventDefault();
        event.stopPropagation();
      }
    }}>
    {rows.map((item, i) => {
      const props: ButtonHTMLAttributes<HTMLButtonElement> = {
        id: id(i), role: 'treeitem', tabIndex: -1, 'aria-level': item.level,
        'aria-setsize': item.size, 'aria-posinset': item.position,
        style: { paddingInlineStart: 'min(' + (6 + (item.level - 1) * 11) + 'px, 21%)' },
        className: 'review-row' + (item.file && item.file === selected ? ' is-active' : '') +
          (i === index ? ' is-cursor' : ''),
        onClick: () => move(item, true),
      };
      if (item.file) return render(item.file, { label: item.label, props });
      const contains = !item.expanded && selected?.path.startsWith(item.path + '/');
      const marker = contains ? ' · contains current file' : '';
      const label = item.path + ' · ' + item.count + (item.count === 1 ? ' changed file' : ' changed files') + marker;
      const Arrow = item.expanded ? ChevronDown : ChevronRight;
      const Icon = item.expanded ? FolderOpen : Folder;
      return <button key={item.key} {...props} type="button" aria-expanded={item.expanded}
        title={label} aria-label={label} data-review-folder={item.path} data-current-folder={contains || undefined}>
        <Arrow size={12} aria-hidden="true" />
        <Icon size={13} aria-hidden="true" />
        <bdi className="review-row-path mono">{item.label}</bdi>
        <span className="review-group-count tabular" aria-hidden="true">{item.count}</span>
      </button>;
    })}
  </div>;
}
