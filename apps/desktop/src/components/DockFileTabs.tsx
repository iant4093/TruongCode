import { useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type RefObject } from 'react';
import { Eye, FolderTree, Pin, X } from 'lucide-react';
import { canPreviewSource, type DockRead } from '../lib/fileSnapshot';
import { filePaths } from '../lib/filePathCopy';
import { getContextMenuRequest, hideContextMenu } from './ContextMenu';
import { showFileTabMenu } from './FileTabsBar';
import { pointFromElement } from '../lib/fieldEdit';
import type { TabScope } from '../lib/quickOpen';
import { useFileTabGestures, useFileTabReveal } from '../lib/fileTabGesture';
import {
  FILE_TAB_LIMIT, fileNumberShortcuts, fileTabFocus, fileTabNavigation, fileTabVisible, guardFileTabAction,
  type FileTabAction, type FileTabs,
} from '../lib/fileTabs';
import type { TreePosition } from '../lib/fileTree';
import { formatChord, type EffectiveKeymap, type KeymapActionId } from '../lib/keymap';

export type DockFileShortcut = (event: globalThis.KeyboardEvent, action: KeymapActionId | null) => boolean;

export interface DockFiles {
  tabs: FileTabs;
  compact: boolean;
  current: string | null;
  preview: (path: string, origin?: TreePosition) => void;
  close: (path: string) => void;
  keep?: () => void;
  edit?: (action: FileTabAction, anchor: HTMLElement) => void;
  search?: (scope: TabScope, anchor: HTMLElement) => void;
  keymap?: EffectiveKeymap;
  shortcut?: RefObject<DockFileShortcut | null>;
  available?: () => boolean;
}

function activate(event: MouseEvent<HTMLButtonElement>) {
  return event.button === 0 && !event.defaultPrevented && !event.altKey && !event.shiftKey &&
    !event.ctrlKey && !event.metaKey && event.currentTarget.isConnected &&
    !event.currentTarget.closest('[hidden],[inert]');
}

/** Manual activation. Focusing and moving among labels never load a file.
 * The one italic path belongs to the displayed source, never to history. */
export function DockFileTabs({
  tabs, compact, current, preview, close, keep, edit, search, keymap, shortcut, available,
}: DockFiles) {
  const strip = useRef<HTMLDivElement>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const paths = tabs.paths.filter(path => filePaths(tabs.workspace, path));
  // Never use a visible index to edit a different, filtered-out path.
  const editable = edit && paths.length === tabs.paths.length;
  const drag = useFileTabGestures(strip, { tabs, available, current, compact }, editable ? edit : undefined);
  const temporary = current && !tabs.paths.includes(current) && filePaths(tabs.workspace, current) ? current : null;
  if (temporary) paths.push(temporary);
  const index = Math.max(0, paths.indexOf(focus && paths.includes(focus) ? focus : current ?? tabs.active ?? ''));
  const reveal = useFileTabReveal(strip, tabs, index, paths[index]);
  function item(i: number) {
    return strip.current?.querySelectorAll<HTMLButtonElement>('.dock-file-label')[i];
  }
  // The browser can count two clicks through a rerender of the same DOM
  // button. An earlier preview (even a temporary one at this path) cannot
  // authorize keeping its replacement.
  const pending = useRef<{ label: HTMLButtonElement; twice: boolean } | null>(null);
  useLayoutEffect(() => {
    if (!temporary || !keep || compact) return;
    const cancel = () => { pending.current = null; };
    const listeners = new AbortController();
    const options = { capture: true, signal: listeners.signal };
    window.addEventListener('blur', cancel, { signal: listeners.signal });
    window.addEventListener('keydown', cancel, options);
    window.addEventListener('contextmenu', cancel, options);
    document.addEventListener('visibilitychange', cancel, options);
    return () => { listeners.abort(); cancel(); };
  }, [tabs, temporary, keep, compact, available]);

  function select(event: MouseEvent<HTMLButtonElement>, path: string) {
    const prior = pending.current;
    pending.current = null;
    if (!activate(event) || (event.detail && drag.suppressClick.current)) return;
    if (path === temporary && keep && !compact && !document.hidden && available?.() !== false) {
      if (event.detail === 1) pending.current = { label: event.currentTarget, twice: false };
      else if (event.detail === 2 && prior?.label === event.currentTarget && !prior.twice) {
        pending.current = { label: event.currentTarget, twice: true };
      }
    }
    if (event.detail <= 1) {
      // A drag preserves the editor selection. Only a completed click
      // establishes this saved label as the viewer's return target.
      if (event.detail && editable && path !== temporary) event.currentTarget.focus({ preventScroll: true });
      preview(path);
    }
  }

  function promote(event: MouseEvent<HTMLButtonElement>, path: string) {
    const prior = pending.current;
    pending.current = null;
    if (!prior?.twice || prior.label !== event.currentTarget || event.detail !== 2 || !activate(event) ||
        path !== temporary || compact || document.hidden || available?.() === false) return;
    event.currentTarget.focus({ preventScroll: true });
    keep?.();
  }

  // Register the exact rendered list and its preview callback, including the
  // tree position captured by FilesPanel. App resolves custom sequences first.
  useLayoutEffect(() => {
    const root = strip.current;
    if (!shortcut || !keymap || !root) return;
    const handle: DockFileShortcut = (event, action) => {
      const panel = root.closest<HTMLElement>('#dock-panel-files');
      const target = event.target;
      if (!panel || !(target instanceof HTMLElement) ||
          !(root.contains(target) || (panel.matches('[data-source-snapshot], .dock-read-panel') &&
            panel.contains(target)))) return false;
      if (action === 'closeTab') {
        // The strip uses manual activation, so the focused path may differ
        // from the preview. Source code itself always owns the displayed path.
        const label = root.contains(target) && target.matches('.dock-file-label, .dock-file-close');
        const code = panel.hasAttribute('data-source-snapshot') && target.matches('.file-viewer-code');
        if (!label && !code) return false;
        event.preventDefault();
        if (shortcut.current !== handle || !fileTabFocus(target, panel) || (available && !available()) ||
            event.repeat || event.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph')) return true;
        if (label && !fileTabVisible(target, root)) return true;
        const at = label ? Array.from(root.children).indexOf(target.parentElement!) : paths.indexOf(current ?? '');
        if (at >= 0 && paths[at]) remove(at);
        return true;
      }
      const navigation = fileTabNavigation(event, keymap, action, paths.length);
      if (!navigation) return false;
      if (shortcut.current !== handle || !fileTabFocus(target, panel)) return true;
      event.preventDefault();
      if (event.repeat) return true;
      const from = current && paths.includes(current) ? paths.indexOf(current) : index;
      const next = 'index' in navigation ? navigation.index : (from + navigation.delta + paths.length) % paths.length;
      const path = paths[next];
      if (path && path !== current) preview(path);
      return true;
    };
    shortcut.current = handle;
    return () => { if (shortcut.current === handle) shortcut.current = null; };
  });
  const menu = useRef<number | null>(null);
  useLayoutEffect(() => () => {
    if (menu.current !== null && getContextMenuRequest()?.id === menu.current) hideContextMenu();
    menu.current = null;
  }, [tabs, current, compact, keymap, available, edit, close, search]);

  if (!paths.length) return null;
  const free = (chord: string) => !keymap ||
    !Object.keys(keymap.byChord).some(binding => binding.split(' ').includes(chord));
  const left = free('Alt+ArrowLeft'), right = free('Alt+ArrowRight'), shiftMenu = free('Shift+F10');
  const actions = (i: number) => editable && i < tabs.paths.length;

  function openMenu(i: number, anchor: HTMLButtonElement, point: { x: number; y: number }) {
    const path = paths[i];
    if (!edit || !actions(i) || !path || available?.() === false ||
        document.hidden || anchor.closest('[hidden],[inert]')) return;
    const hint = (action: 'closeTab' | 'reopenClosedTab') => {
      const key = keymap?.bindings[action][0];
      return key && keymap ? formatChord(key, keymap.isMac) : '';
    };
    // A replaced menu, owner or path cannot act on the next file at this index.
    const current = () => menu.current === id && !getContextMenuRequest() && item(i) === anchor &&
      anchor.isConnected && !document.hidden && !anchor.closest('[hidden],[inert]') && available?.() !== false;
    const claim = () => {
      if (!current()) return false;
      const active = document.activeElement;
      if (active !== document.body && active !== anchor && !active?.closest('[role="menu"]')) return false;
      anchor.focus({ preventScroll: true });
      return document.activeElement === anchor;
    };
    const id = showFileTabMenu(path, i, anchor, point, {
      tabs, closeHint: hint('closeTab'), reopenHint: hint('reopenClosedTab'),
      restoreFocus: () => { claim(); },
      onTabSearch: search && (scope => { if (claim()) search(scope, anchor); }),
      onAction(action) {
        if (!claim()) return;
        if (action.type === 'close') remove(i);
        else if (action.type === 'reopen') {
          // Wait for the dismissed menu to leave the DOM before the reader
          // verifies that the original label still owns keyboard focus.
          queueMicrotask(() => { if (current() && document.activeElement === anchor) edit(action, anchor); });
        } else edit(action, anchor);
      },
    });
    menu.current = id;
  }
  function key(event: KeyboardEvent<HTMLButtonElement>, i: number) {
    if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.nativeEvent.isComposing ||
        event.nativeEvent.keyCode === 229 || event.getModifierState('AltGraph') ||
        event.currentTarget !== document.activeElement) return;
    const label = event.currentTarget;
    const stripRoot = strip.current;
    if (actions(i) && stripRoot) {
      const menuKey = !event.altKey && (event.shiftKey ? event.key === 'F10' && shiftMenu : event.key === 'ContextMenu');
      const delta = event.altKey && !event.shiftKey ?
        (left && event.key === 'ArrowLeft' ? -1 : right && event.key === 'ArrowRight' ? 1 : 0) : 0;
      if (menuKey || delta) {
        event.preventDefault();
        event.stopPropagation();
        if (event.repeat || !fileTabFocus(label, stripRoot) || available?.() === false ||
            !fileTabVisible(label, stripRoot)) return;
        if (menuKey) openMenu(i, label, pointFromElement(label));
        else if (i + delta >= 0 && i + delta < tabs.paths.length) {
          edit?.({ type: 'move', path: paths[i]!, to: i + delta }, label);
        }
        return;
      }
    }
    if (event.shiftKey || event.altKey) return;
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? paths.length - 1 :
      event.key === 'ArrowLeft' ? (i + paths.length - 1) % paths.length :
        event.key === 'ArrowRight' ? (i + 1) % paths.length : null;
    if (next === null && event.key !== 'Delete' && event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    event.stopPropagation();
    if (next !== null) item(next)?.focus({ preventScroll: true });
    else if (!event.repeat) {
      if (event.key === 'Delete') remove(i);
      else preview(paths[i]!);
    }
  }
  function remove(i: number) {
    const button = item(i);
    if (button?.parentElement?.contains(document.activeElement)) {
      item(i === paths.length - 1 ? i - 1 : i + 1)?.focus({ preventScroll: true });
      if (paths.length === 1) document.getElementById('dock-tab-files')?.focus({ preventScroll: true });
    }
    close(paths[i]!);
  }

  return <div className="dock-file-tabs">
    <div className="dock-file-strip" ref={strip} role="toolbar" aria-label="Open workspace files"
      onKeyDownCapture={guardFileTabAction} onClickCapture={guardFileTabAction}
      aria-description="Use the arrow keys to choose a path, Enter to open, Delete to close.">
      {paths.map((path, i) => {
        const name = path.slice(path.lastIndexOf('/') + 1);
        const other = paths.some(p => p !== path && (p === name || p.endsWith('/' + name)));
        const action = path === current ? 'Current file' : compact || !canPreviewSource(tabs.workspace, path)
          ? 'Open in viewer' : 'Preview beside chat';
        const label = path === temporary ? 'Temporary preview' : action;
        const middle = (event: MouseEvent<HTMLButtonElement>) => drag.middleButton(event, () => remove(i));
        return <div className="dock-file-tab" key={path} data-current={path === current || undefined}
          data-temporary={path === temporary || undefined}
          onContextMenu={actions(i) ? event => {
            event.preventDefault();
            event.stopPropagation();
            const anchor = item(i);
            if (anchor) openMenu(i, anchor, { x: event.clientX, y: event.clientY });
          } : undefined}>
          <button type="button" className="dock-file-label" title={label + ' · ' + path}
            tabIndex={i === index ? 0 : -1} aria-pressed={path === current}
            data-file-tab-path={path} aria-haspopup={actions(i) ? 'menu' : undefined}
            aria-keyshortcuts={'Delete' + (keymap && shortcut ? fileNumberShortcuts(i, paths.length, keymap.isMac) : '') +
              (actions(i) ? (shiftMenu ? ' Shift+F10' : '') + (left && i > 0 ? ' Alt+ArrowLeft' : '') +
                (right && i < tabs.paths.length - 1 ? ' Alt+ArrowRight' : '') : '')}
            aria-label={label + ' · ' + path}
            onFocus={event => { setFocus(path); reveal(event.currentTarget); }}
            onKeyDown={event => key(event, i)}
            onPointerDown={event => drag.arm(event, path, i)}
            onMouseDown={event => {
              if (event.button === 0 && (drag.cancelPress.current ||
                  (path === temporary && keep && activate(event)))) event.preventDefault();
              middle(event);
            }}
            onAuxClick={middle}
            aria-description={path === temporary && keep && !compact ? 'Double-click or use Keep to retain this preview.' : undefined}
            onClick={event => select(event, path)}
            onDoubleClick={event => promote(event, path)}>
            {path === temporary && <Eye size={12} aria-hidden="true" />}
            <bdi>{name}</bdi>
            {other && path !== name && <small dir="auto">{path.slice(0, -name.length - 1)}</small>}
          </button>
          <button type="button" className="icon-button dock-file-close" tabIndex={-1}
            title={'Close ' + path} aria-label={'Close ' + path} onClick={event => {
              if (activate(event)) remove(i);
            }}>
            <X size={12} aria-hidden="true" />
          </button>
        </div>;
      })}
    </div>
    {keep && <button type="button" className="button button-quiet dock-file-keep"
      title={tabs.paths.length >= FILE_TAB_LIMIT ? 'Keep this path and move an inactive tab to history' :
        'Keep this path in the open files for this chat'} onClick={event => {
        if (!activate(event) || !temporary || compact || document.hidden || available?.() === false) return;
        // WebKit can leave the document body focused after pressing Keep.
        // Restore the retained label only if another control hasn't taken focus.
        if (strip.current?.parentElement?.contains(document.activeElement) ||
            (event.detail && document.activeElement === document.body && document.hasFocus())) {
          item(paths.length - 1)?.focus({ preventScroll: true });
        }
        keep();
      }}><Pin size={12} aria-hidden="true" />Keep</button>}
  </div>;
}

export function DockReadPanel({ files, read, showTree, viewer }: {
  files: DockFiles; read: DockRead; showTree: () => void; viewer: () => void;
}) {
  const back = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (document.activeElement === document.body && !document.hidden &&
        !back.current?.closest('[hidden],[inert]') && !document.querySelector('[aria-modal="true"],dialog[open]')) {
      back.current?.focus({ preventScroll: true });
    }
  }, [read]);
  return <section className="dock-panel dock-read-panel" id="dock-panel-files" role="tabpanel"
    aria-labelledby="dock-tab-files" data-dock-panel="files">
    <DockFileTabs {...files} />
    <div className="dock-read-status">
      <span role="status">{read.phase === 'loading' ? 'Reading source…' : read.phase === 'failed' ?
        'This file could not be previewed. Only complete text files up to 512 KiB and 8,192 lines can be shown here.' :
        'Choose an open file or return to the file tree.'}</span>
      <button type="button" ref={back} className="button button-quiet" onClick={showTree}>
        <FolderTree size={14} aria-hidden="true" />Show file tree</button>
      {read.phase === 'failed' && <button type="button" className="button button-quiet" onClick={viewer}>Open in viewer</button>}
    </div>
  </section>;
}
