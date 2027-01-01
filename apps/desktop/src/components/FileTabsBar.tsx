import { useLayoutEffect, useMemo, useRef } from 'react';
import type { MouseEvent as ReactMouseEvent } from 'react';
import { ArrowLeft, ArrowRight, Plus, RotateCcw, Search, X } from 'lucide-react';
import {
  fileNumberShortcuts, fileTabFocus, fileTabNavigation, fileTabVisible, guardFileTabAction,
  type FileTabAction, type FileTabs,
} from '../lib/fileTabs';
import {
  ariaKeyshortcutsForChord, chordFromEvent, effectiveKeymap, formatChord, resolveKeymapAction,
  type EffectiveKeymap, type KeymapOverrides,
} from '../lib/keymap';
import { pointFromElement } from '../lib/fieldEdit';
import { useFileTabGestures, useFileTabReveal } from '../lib/fileTabGesture';
import type { TabScope } from '../lib/quickOpen';
import { getContextMenuRequest, showContextMenu } from './ContextMenu';

export interface FileTabControls {
  tabs: FileTabs;
  isMac: boolean;
  overrides: KeymapOverrides;
  keymap?: EffectiveKeymap;
  /** Refuse actions from a superseded file, owner or shortcut configuration. */
  shortcutsCurrent?: () => boolean;
  onAction: (action: FileTabAction) => void;
  onNew: () => void;
  onTabSearch?: (scope: TabScope, anchor: HTMLElement) => void;
  /** Only a keyboard close arms the guard against closing a chat after the last file. */
  onCloseFileKey?: (path: string) => void;
  onCloseSessionTab?: () => void;
}

// The file pane shares the default New session chord, but its aliases
// must never override another configured action or a sequence stroke.
function newFileAlias({ byChord }: EffectiveKeymap) {
  const owner = byChord['Mod+T'];
  return (!owner || owner === 'newSession') &&
    !Object.keys(byChord).some(key => key.includes(' ') && key.split(' ').includes('Mod+T'));
}

/** Resolve the viewer's shortcuts before either the focus trap or session
 * navigation. Only the file pane owns the extra OpenCode tab chords. */
export function handleFileTabKey(event: KeyboardEvent, controls: FileTabControls, panel?: HTMLElement | null): boolean {
  const { isMac, overrides, tabs, onAction, onNew } = controls;
  const chord = chordFromEvent(event, isMac);
  if (!chord || event.defaultPrevented || !tabs.active || event.getModifierState?.('AltGraph') ||
      /^(Dead|Process|Unidentified|Compose)$/.test(event.key)) return false;
  const keymap = controls.keymap?.isMac === isMac ? controls.keymap : effectiveKeymap(overrides, isMac);
  const action = chord === 'Mod+T' && newFileAlias(keymap) ? 'quickOpen' : resolveKeymapAction(event, keymap, isMac);
  if (action === 'addFileSelection') return false;
  const navigation = fileTabNavigation(event, keymap, action, tabs.paths.length);
  if (navigation && panel !== undefined) {
    // Window-level commands have no element target. Use the live focus only
    // for those events. A key from a different control must not be rerouted.
    const globalKey = event.target === document || (event.target instanceof Window && event.target.document === document);
    const target = globalKey ? document.activeElement : event.target;
    if (!fileTabFocus(target, panel)) return false;
  }
  const closeFile = controls.onCloseFileKey ?? ((path: string) => onAction({ type: 'close', path }));
  const run = action === 'closeTab' ? () => closeFile(tabs.active!)
    : action === 'closeSessionTab' ? controls.onCloseSessionTab
    : action === 'reopenClosedTab' ? () => onAction({ type: 'reopen' })
    : action === 'quickOpen' ? onNew
    : navigation ? () => {
        if ('delta' in navigation) return onAction({ type: 'step', delta: navigation.delta });
        const path = tabs.paths[navigation.index];
        if (path && path !== tabs.active) onAction({ type: 'open', path });
      }
    : null;
  if (!run || controls.shortcutsCurrent?.() === false) return false;
  event.preventDefault();
  event.stopPropagation();
  if (!event.repeat) run();
  return true;
}

export function showFileTabMenu(
  path: string, index: number, anchor: HTMLElement, point: { x: number; y: number },
  { tabs: { paths, closed }, onAction, onTabSearch, closeHint, reopenHint, focusActive, restoreFocus }:
    Pick<FileTabControls, 'tabs' | 'onAction' | 'onTabSearch'> & {
      closeHint: string;
      reopenHint: string;
      focusActive?: () => void;
      restoreFocus?: () => void;
    },
) {
  return showContextMenu({
    ...point, anchor, restoreFocus, label: 'File tab actions', header: { title: path },
    sections: [
      ...(onTabSearch ? [{ id: 'search', items: [
        { id: 'open-list', label: 'Find open file…', icon: Search,
          onSelect: () => onTabSearch('open', anchor) },
        { id: 'closed-list', label: 'Recently closed files…', icon: RotateCcw,
          enabled: closed.length > 0, onSelect: () => onTabSearch('closed', anchor) },
      ] }] : []),
      { id: 'position', items: [
        { id: 'left', label: 'Move left', icon: ArrowLeft, enabled: index > 0,
          restoreFocusOnSelect: true, onSelect: () => onAction({ type: 'move', path, to: index - 1 }) },
        { id: 'right', label: 'Move right', icon: ArrowRight, enabled: index < paths.length - 1,
          restoreFocusOnSelect: true, onSelect: () => onAction({ type: 'move', path, to: index + 1 }) },
      ] },
      { id: 'close', items: [
        { id: 'close', label: 'Close file', icon: X, shortcut: closeHint,
          onSelect: () => { onAction({ type: 'close', path }); focusActive?.(); } },
        { id: 'others', label: 'Close other files', enabled: paths.length > 1,
          onSelect: () => { onAction({ type: 'keep', path }); focusActive?.(); } },
        { id: 'close-right', label: 'Close files to the right', enabled: index < paths.length - 1,
          onSelect: () => { onAction({ type: 'closeRight', path }); focusActive?.(); } },
        { id: 'reopen', label: 'Reopen closed file', icon: RotateCcw, shortcut: reopenHint,
          enabled: closed.length > 0, onSelect: () => onAction({ type: 'reopen' }) },
      ] },
    ],
  });
}

export function FileTabsBar(controls: FileTabControls & { suspended?: boolean; onFocusSource?: () => void }) {
  const { tabs, isMac, overrides, keymap, onAction, onNew, onTabSearch, suspended } = controls;
  const strip = useRef<HTMLDivElement>(null);
  const drag = useFileTabGestures(strip, { tabs, suspended, available: controls.shortcutsCurrent },
    action => onAction(action));
  const { paths, active, closed } = tabs;
  const effective = useMemo(() => keymap?.isMac === isMac ? keymap : effectiveKeymap(overrides, isMac),
    [keymap, overrides, isMac]);
  const { bindings: keys } = effective;
  const closeHint = keys.closeTab[0] ? formatChord(keys.closeTab[0], isMac) : '';
  const reopenHint = keys.reopenClosedTab[0] ? formatChord(keys.reopenClosedTab[0], isMac) : '';
  const newKey = !active || suspended ? undefined : newFileAlias(effective) ? 'Mod+T'
    : keys.quickOpen.find(key => !key.includes(' ') && effective.byChord[key] === 'quickOpen');
  const focusActive = () => strip.current?.querySelector<HTMLElement>('[aria-selected=true]')?.focus();

  const keepHidden = useRef<HTMLElement | null>(null);
  const revealActive = useFileTabReveal(strip, tabs, active ? paths.indexOf(active) : -1,
    active ?? undefined, suspended, keepHidden);
  useLayoutEffect(() => { keepHidden.current = null; });

  function closeCell(path: string, cell: Element | null) {
    const list = strip.current;
    if (!list || cell?.parentElement !== list || suspended || getContextMenuRequest() ||
        controls.shortcutsCurrent?.() === false) return;
    const origin = document.activeElement;
    const selected = path !== active ? list.querySelector<HTMLElement>('[aria-selected=true]') : null;
    const target = cell.contains(origin) && fileTabFocus(origin, list) ? selected : null;
    // A background middle close can shift the selected tab's index.
    // Leave a manual scroll intact if that tab was already out of view.
    if (!target && selected?.parentElement && active && paths.indexOf(path) < paths.indexOf(active)) {
      const tab = selected.parentElement.getBoundingClientRect();
      const view = list.getBoundingClientRect();
      if (tab.left < view.left - 1 || tab.right > view.right + 1) keepHidden.current = selected.parentElement;
    }
    onAction({ type: 'close', path });
    // Closing an inactive tab leaves the viewer mounted. Recover focus
    // before React removes the label, unless another control has taken it.
    if (!target || strip.current !== list || !list.contains(target) || !document.hasFocus() ||
        getContextMenuRequest() || !fileTabFocus(origin, list)) return;
    target.focus({ preventScroll: true });
    if (fileTabFocus(target, list)) revealActive(target);
  }

  function middleButton(event: ReactMouseEvent<HTMLDivElement>, path: string) {
    drag.middleButton(event, cell => closeCell(path, cell));
  }

  // WebKit can leave focus on the body after a mouse click. Establish
  // the return target before Quick Open or the reopen read takes over.
  function focusTool(event: ReactMouseEvent<HTMLButtonElement>) {
    const button = event.currentTarget;
    const doc = button.ownerDocument;
    if (!event.detail || event.defaultPrevented || suspended || doc.activeElement !== doc.body ||
        !doc.hasFocus() || !button.isConnected || button.closest('[hidden], [inert], [aria-hidden="true"]') ||
        getContextMenuRequest() || Array.from(doc.querySelectorAll('dialog[open], [aria-modal="true"]'))
          .some(dialog => !dialog.contains(button))) return;
    button.focus({ preventScroll: true });
  }

  function menu(path: string, index: number, anchor: HTMLElement, point: { x: number; y: number }) {
    showFileTabMenu(path, index, anchor, point, { tabs, onAction, onTabSearch, closeHint, reopenHint, focusActive });
  }

  return (
    <div className="file-tabs-bar">
      <div ref={strip} className="file-tabs" role="tablist" aria-label="Open files"
        onKeyDownCapture={guardFileTabAction} onClickCapture={guardFileTabAction}>
        {paths.map((path, index) => {
          const selected = path === active;
          const focusSource = selected && !suspended ? controls.onFocusSource : undefined;
          const name = path.split('/').pop()!;
          const duplicated = paths.some((other) => other !== path && other.split('/').pop() === name);
          return (
            <div className="file-tab" key={path} data-selected={selected || undefined}
              onMouseDown={event => middleButton(event, path)}
              onAuxClick={event => middleButton(event, path)}
              onContextMenu={(event) => {
                event.preventDefault();
                event.stopPropagation();
                menu(path, index, event.currentTarget.querySelector('button')!, {
                  x: event.clientX, y: event.clientY,
                });
              }}>
              <button type="button" className="file-tab-label" role="tab" tabIndex={selected ? 0 : -1}
                aria-selected={selected} aria-label={path} title={focusSource ? path + ' · ↓ Focus source line' : path}
                aria-description={focusSource ? 'Press Arrow Down to focus the current source line.' : undefined}
                aria-controls={selected ? 'file-tab-body' : undefined}
                aria-keyshortcuts={'Alt+ArrowLeft Alt+ArrowRight' + (focusSource ? ' ArrowDown' : '') +
                  (suspended ? '' : fileNumberShortcuts(index, paths.length, isMac))}
                onPointerDown={(event) => drag.arm(event, path, index)}
                onMouseDown={(event) => {
                  // Preserve the source selection and Find caret until a click commits.
                  if (drag.cancelPress.current && event.button === 0) event.preventDefault();
                }}
                onClick={(event) => {
                  if (event.detail && drag.suppressClick.current) return;
                  event.currentTarget.focus({ preventScroll: true });
                  onAction({ type: 'open', path });
                }}
                onKeyDown={(event) => {
                  if (event.nativeEvent.isComposing || event.ctrlKey || event.metaKey) return;
                  if (event.key === 'ArrowDown' && focusSource) {
                    const button = event.currentTarget;
                    const list = strip.current;
                    if (event.defaultPrevented || event.altKey || event.shiftKey || event.nativeEvent.keyCode === 229 ||
                        event.getModifierState('AltGraph') || !list || !fileTabFocus(button, list) ||
                        !document.hasFocus() || getContextMenuRequest() || controls.shortcutsCurrent?.() === false) return;
                    event.preventDefault();
                    event.stopPropagation();
                    if (event.repeat || !fileTabVisible(button, list)) return;
                    const bounds = button.parentElement?.getBoundingClientRect();
                    if (bounds?.width && bounds.height && bounds.bottom > 0 && bounds.top < window.innerHeight &&
                        getComputedStyle(button).visibility === 'visible') focusSource();
                    return;
                  }
                  const delta = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0;
                  if (delta) {
                    if (event.altKey) onAction({ type: 'move', path, to: index + delta });
                    else onAction({ type: 'step', delta });
                  } else if (event.key === 'Home' || event.key === 'End') {
                    onAction({ type: 'open', path: paths[event.key === 'Home' ? 0 : paths.length - 1]! });
                  } else if (event.key === 'Delete') {
                    if (!event.repeat && !event.defaultPrevented && event.nativeEvent.keyCode !== 229 &&
                        fileTabFocus(event.currentTarget, strip.current)) closeCell(path, event.currentTarget.parentElement);
                  } else if (event.key === 'ContextMenu' || (event.key === 'F10' && event.shiftKey)) {
                    menu(path, index, event.currentTarget, pointFromElement(event.currentTarget));
                  } else return;
                  event.stopPropagation();
                  event.preventDefault();
                }}>
                {duplicated ? path : name}
              </button>
              <button type="button" className="icon-button file-tab-close" tabIndex={-1}
                aria-label={'Close file ' + path} title={('Close file ' + closeHint).trim()}
                onClick={() => { onAction({ type: 'close', path }); focusActive(); }}>
                <X size={12} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>
      <button type="button" className="icon-button" onClickCapture={focusTool} onClick={onNew}
        aria-label="Open another file" title={newKey ? 'Open another file ' + formatChord(newKey, isMac) : 'Open another file'}
        aria-keyshortcuts={newKey ? ariaKeyshortcutsForChord(newKey, isMac) ?? undefined : undefined}>
        <Plus size={15} aria-hidden="true" />
      </button>
      {closed[0] && (
        <button type="button" className="icon-button" onClickCapture={focusTool} onClick={() => onAction({ type: 'reopen' })}
          aria-label={'Reopen ' + closed[0]} title={('Reopen ' + closed[0] + ' ' + reopenHint).trim()}>
          <RotateCcw size={14} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
