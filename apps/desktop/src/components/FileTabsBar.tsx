import { useLayoutEffect, useMemo, useRef } from 'react';
import type { MouseEvent as ReactMouseEvent, PointerEvent as ReactPointerEvent, RefObject } from 'react';
import { ArrowLeft, ArrowRight, Plus, RotateCcw, Search, X } from 'lucide-react';
import {
  fileNumberShortcuts, fileTabDropIndex, fileTabFocus, fileTabNavigation, guardFileTabAction,
  type FileTabAction, type FileTabs,
} from '../lib/fileTabs';
import {
  ariaKeyshortcutsForChord, chordFromEvent, effectiveKeymap, formatChord, resolveKeymapAction,
  type EffectiveKeymap, type KeymapOverrides,
} from '../lib/keymap';
import { pointFromElement } from '../lib/fieldEdit';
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

function watchPress(cancel: () => void) {
  const listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };
  const timeout = window.setTimeout(cancel, 30_000);
  window.addEventListener('pointerdown', cancel, options);
  window.addEventListener('blur', cancel, { signal: listeners.signal });
  window.addEventListener('resize', cancel, options);
  window.addEventListener('contextmenu', cancel, options);
  document.addEventListener('visibilitychange', cancel, options);
  return {
    options,
    stop() {
      listeners.abort();
      window.clearTimeout(timeout);
    },
  };
}

interface MiddlePress {
  cell: Element;
  down: PointerEvent;
  armed: boolean;
  current?: () => boolean;
  up?: PointerEvent;
}

function plainMiddle(event: MouseEvent | ReactMouseEvent) {
  return event.button === 1 && !event.defaultPrevented && event.detail < 2 &&
    !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
}

function middleAvailable(cell: Element) {
  return cell.isConnected && !cell.closest('[hidden],[inert],[aria-hidden="true"]') &&
    !document.hidden && !getContextMenuRequest() &&
    !Array.from(document.querySelectorAll('[aria-modal="true"],dialog[open],[role="menu"]'))
      .some(overlay => !overlay.contains(cell));
}

/** Mouse and pen rearrange only live file labels. Touch and horizontal
 * scrolling stay native. No document drag payload or path leaves this strip. */
function useFileTabGestures(
  strip: RefObject<HTMLDivElement | null>, { tabs, onAction, shortcutsCurrent }: FileTabControls,
  suspended: boolean,
) {
  const cancelPress = useRef<(() => void) | null>(null);
  const suppressClick = useRef(false);
  const middle = useRef<MiddlePress | null>(null);

  // Capture before a menu can dismiss itself on document pointerdown.
  // Mouse down consumes native focus/autoscroll. Only the matching auxclick
  // after a real mouse release may close the original, still-current tab.
  useLayoutEffect(() => {
    function start(event: PointerEvent) {
      if (event.button !== 1 || suspended || !event.isPrimary || event.pointerType !== 'mouse' ||
          event.buttons !== 4 || !plainMiddle(event) || !(event.target instanceof Element)) return;
      const cell = event.target.closest('.file-tab');
      if (!cell || cell.parentElement !== strip.current || !middleAvailable(cell)) return;
      cancelPress.current?.();
      const press: MiddlePress = { cell, down: event, armed: false };
      middle.current = press;
      const { options, stop } = watchPress(cancel);
      let expiry: number | undefined;
      function cancel() {
        stop();
        window.clearTimeout(expiry);
        middle.current = null;
        cancelPress.current = null;
      }
      function track(next: PointerEvent) {
        if (next.pointerId !== event.pointerId || next.pointerType !== 'mouse' || !next.isPrimary ||
            next.altKey || next.metaKey || next.ctrlKey || next.shiftKey || press.up ||
            Math.hypot(next.clientX - event.clientX, next.clientY - event.clientY) >= 4) return cancel();
        if (next.type === 'pointermove') {
          if (next.buttons !== 4) cancel();
          return;
        }
        if (!press.armed || next.button !== 1 || next.buttons !== 0 ||
            !(next.target instanceof Node) || !press.cell.contains(next.target)) return cancel();
        press.up = next;
        // A release without an auxclick must not arm a later event.
        expiry = window.setTimeout(cancel, 0);
      }
      cancelPress.current = cancel;
      window.addEventListener('pointermove', track, options);
      window.addEventListener('pointerup', track, options);
      window.addEventListener('pointercancel', cancel, options);
      window.addEventListener('lostpointercapture', cancel, options);
      strip.current?.addEventListener('scroll', cancel, options);
    }
    window.addEventListener('pointerdown', start, true);
    return () => {
      window.removeEventListener('pointerdown', start, true);
      cancelPress.current?.();
    };
  }, [tabs, suspended, strip]);

  function middleButton(event: ReactMouseEvent<HTMLDivElement>, path: string) {
    if (event.button !== 1) return;
    const press = middle.current;
    const valid = press && press.cell === event.currentTarget && plainMiddle(press.down) &&
      plainMiddle(event) && middleAvailable(press.cell) && shortcutsCurrent?.() !== false;
    event.preventDefault();
    event.stopPropagation();
    if (!press) return;
    if (valid && event.type === 'mousedown' && event.buttons === 4 && !press.armed) {
      press.armed = true;
      press.current = shortcutsCurrent;
      return;
    }
    cancelPress.current?.();
    if (!valid || event.type !== 'auxclick' || event.buttons !== 0 || !press.up || !plainMiddle(press.up) ||
        ('pointerId' in event.nativeEvent && event.nativeEvent.pointerId !== press.down.pointerId) ||
        press.current?.() === false) return;
    if (path !== tabs.active && press.cell.contains(document.activeElement)) {
      strip.current?.querySelector<HTMLElement>('[aria-selected=true]')?.focus({ preventScroll: true });
    }
    onAction({ type: 'close', path });
  }

  useLayoutEffect(() => {
    function key(event: KeyboardEvent) {
      if (!cancelPress.current || event.isComposing || event.keyCode === 229) return;
      cancelPress.current();
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
      }
    }
    window.addEventListener('keydown', key, true);
    return () => window.removeEventListener('keydown', key, true);
  }, []);

  function arm(event: ReactPointerEvent<HTMLButtonElement>, path: string, index: number) {
    if (event.button === 1) return;
    cancelPress.current?.();
    suppressClick.current = false;
    const anchor = event.currentTarget;
    if (!strip.current || suspended || tabs.paths.length < 2 || event.defaultPrevented || !event.isPrimary ||
        (event.pointerType !== 'mouse' && event.pointerType !== 'pen') || event.button !== 0 ||
        event.altKey || event.ctrlKey || event.shiftKey || event.metaKey) return;
    const list = strip.current;
    const items = Array.from(list.querySelectorAll<HTMLElement>('.file-tab'));
    const current = () => anchor.isConnected && list.contains(anchor) && !list.closest('[inert], [hidden]') &&
      !getContextMenuRequest() && shortcutsCurrent?.() !== false;
    if (!items[index]?.contains(anchor) || !current()) return;

    const { pointerId, clientX, clientY } = event;
    const { options, stop } = watchPress(cancel);
    let dragging = false;
    let marker: HTMLElement | undefined;
    let frame = 0;
    let x = clientX;
    let y = clientY;

    function finish(cancelled: boolean) {
      stop();
      if (frame) window.cancelAnimationFrame(frame);
      cancelPress.current = null;
      suppressClick.current = cancelled || dragging;
      delete anchor.dataset.moving;
      if (marker) delete marker.dataset.drop;
      if (anchor.hasPointerCapture?.(pointerId)) anchor.releasePointerCapture(pointerId);
    }
    function cancel() { finish(true); }
    function mark(to: number | null) {
      const next = to === null ? undefined : items[to];
      if (marker !== next) {
        if (marker) delete marker.dataset.drop;
        marker = next;
        if (marker && to !== null) marker.dataset.drop = to < index ? 'before' : 'after';
      }
      return to;
    }
    function locate(scroll: boolean): number | null {
      const rect = list.getBoundingClientRect();
      if (x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom ||
          !list.contains(document.elementFromPoint(x, y))) return mark(null);
      const edge = Math.min(28, rect.width / 4);
      // Fine positioning near the boundary, faster travel at the very edge.
      const dx = Math.round(Math.min(x - rect.left - edge, 0) + Math.max(x - rect.right + edge, 0));
      if (scroll && dx && !frame && (dx < 0 ? list.scrollLeft > 0 :
        list.scrollLeft < list.scrollWidth - list.clientWidth - 1)) {
        frame = window.requestAnimationFrame(() => {
          frame = 0;
          if (!current()) return cancel();
          const offset = list.scrollLeft;
          list.scrollLeft += dx;
          locate(offset !== list.scrollLeft);
        });
      }
      return mark(fileTabDropIndex(items.map((el) => el.getBoundingClientRect()), x, index));
    }
    function move(e: PointerEvent) {
      if (e.pointerId !== pointerId) return;
      const up = e.type === 'pointerup';
      if (!current() || e.altKey || e.ctrlKey || e.shiftKey || e.metaKey ||
          (up ? e.button !== 0 : e.buttons !== 1)) return cancel();
      x = e.clientX;
      y = e.clientY;
      if (!dragging && Math.hypot(x - clientX, y - clientY) >= 4) {
        dragging = true;
        anchor.dataset.moving = 'true';
        if (!up) {
          try { anchor.setPointerCapture?.(pointerId); } catch { return cancel(); }
        }
      }
      if (frame) { window.cancelAnimationFrame(frame); frame = 0; }
      const to = dragging ? locate(!up) : null;
      if (!up) return;
      finish(false);
      if (to !== null) onAction({ type: 'move', path, to });
    }

    const lost = (e: PointerEvent) => { if (e.pointerId === pointerId) cancel(); };
    cancelPress.current = cancel;
    window.addEventListener('pointermove', move, options);
    window.addEventListener('pointerup', move, options);
    window.addEventListener('pointercancel', lost, options);
    anchor.addEventListener('lostpointercapture', lost, options);
  }

  return { arm, cancelPress, suppressClick, middleButton };
}

export function FileTabsBar(controls: FileTabControls & { suspended?: boolean }) {
  const { tabs, isMac, overrides, keymap, onAction, onNew, onTabSearch, suspended } = controls;
  const strip = useRef<HTMLDivElement>(null);
  const drag = useFileTabGestures(strip, controls, !!suspended);
  const { paths, active, closed } = tabs;
  const effective = useMemo(() => keymap?.isMac === isMac ? keymap : effectiveKeymap(overrides, isMac),
    [keymap, overrides, isMac]);
  const { bindings: keys } = effective;
  const closeHint = keys.closeTab[0] ? formatChord(keys.closeTab[0], isMac) : '';
  const reopenHint = keys.reopenClosedTab[0] ? formatChord(keys.reopenClosedTab[0], isMac) : '';
  const newKey = !active || suspended ? undefined : newFileAlias(effective) ? 'Mod+T'
    : keys.quickOpen.find(key => !key.includes(' ') && effective.byChord[key] === 'quickOpen');
  const focusActive = () => strip.current?.querySelector<HTMLElement>('[aria-selected=true]')?.focus();

  useLayoutEffect(() => {
    const current = strip.current?.querySelector<HTMLElement>('[aria-selected=true]');
    current?.parentElement?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [paths, active]);

  function menu(path: string, index: number, anchor: HTMLElement, point: { x: number; y: number }) {
    showContextMenu({
      ...point, anchor, label: 'File tab actions', header: { title: path },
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
            onSelect: () => { onAction({ type: 'close', path }); focusActive(); } },
          { id: 'others', label: 'Close other files', enabled: paths.length > 1,
            onSelect: () => { onAction({ type: 'keep', path }); focusActive(); } },
          { id: 'close-right', label: 'Close files to the right', enabled: index < paths.length - 1,
            onSelect: () => { onAction({ type: 'closeRight', path }); focusActive(); } },
          { id: 'reopen', label: 'Reopen closed file', icon: RotateCcw, shortcut: reopenHint,
            enabled: closed.length > 0, onSelect: () => onAction({ type: 'reopen' }) },
        ] },
      ],
    });
  }

  return (
    <div className="file-tabs-bar">
      <div ref={strip} className="file-tabs" role="tablist" aria-label="Open files"
        onKeyDownCapture={guardFileTabAction} onClickCapture={guardFileTabAction}>
        {paths.map((path, index) => {
          const selected = path === active;
          const name = path.split('/').pop()!;
          const duplicated = paths.some((other) => other !== path && other.split('/').pop() === name);
          return (
            <div className="file-tab" key={path} data-selected={selected || undefined}
              onMouseDown={event => drag.middleButton(event, path)}
              onAuxClick={event => drag.middleButton(event, path)}
              onContextMenu={(event) => {
                event.preventDefault();
                event.stopPropagation();
                menu(path, index, event.currentTarget.querySelector('button')!, {
                  x: event.clientX, y: event.clientY,
                });
              }}>
              <button type="button" className="file-tab-label" role="tab" tabIndex={selected ? 0 : -1}
                aria-selected={selected} aria-label={path} title={path}
                aria-controls={selected ? 'file-tab-body' : undefined}
                aria-keyshortcuts={'Alt+ArrowLeft Alt+ArrowRight' +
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
                  const delta = event.key === 'ArrowLeft' ? -1 : event.key === 'ArrowRight' ? 1 : 0;
                  if (delta) {
                    if (event.altKey) onAction({ type: 'move', path, to: index + delta });
                    else onAction({ type: 'step', delta });
                  } else if (event.key === 'Home' || event.key === 'End') {
                    onAction({ type: 'open', path: paths[event.key === 'Home' ? 0 : paths.length - 1]! });
                  } else if (event.key === 'Delete') {
                    if (!event.repeat) onAction({ type: 'close', path });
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
      <button type="button" className="icon-button" onClick={onNew}
        aria-label="Open another file" title={newKey ? 'Open another file ' + formatChord(newKey, isMac) : 'Open another file'}
        aria-keyshortcuts={newKey ? ariaKeyshortcutsForChord(newKey, isMac) ?? undefined : undefined}>
        <Plus size={15} aria-hidden="true" />
      </button>
      {closed[0] && (
        <button type="button" className="icon-button" onClick={() => onAction({ type: 'reopen' })}
          aria-label={'Reopen ' + closed[0]} title={('Reopen ' + closed[0] + ' ' + reopenHint).trim()}>
          <RotateCcw size={14} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
