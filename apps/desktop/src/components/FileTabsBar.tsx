import { useLayoutEffect, useMemo, useRef } from 'react';
import { ArrowLeft, ArrowRight, Plus, RotateCcw, Search, X } from 'lucide-react';
import type { FileTabAction, FileTabs } from '../lib/fileTabs';
import {
  chordFromEvent, effectiveKeymap, formatChord, resolveKeymapAction, type EffectiveKeymap, type KeymapOverrides,
} from '../lib/keymap';
import { pointFromElement } from '../lib/fieldEdit';
import type { TabScope } from '../lib/quickOpen';
import { showContextMenu } from './ContextMenu';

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

/** Resolve the viewer's shortcuts before either the focus trap or session
 * navigation. Only the file pane owns the extra OpenCode tab chords. */
export function handleFileTabKey(event: KeyboardEvent, controls: FileTabControls): boolean {
  const { isMac, overrides, tabs, onAction, onNew } = controls;
  const chord = chordFromEvent(event, isMac);
  if (!chord || event.defaultPrevented || !tabs.active || event.getModifierState?.('AltGraph') ||
      /^(Dead|Process|Unidentified|Compose)$/.test(event.key)) return false;
  const keymap = controls.keymap?.isMac === isMac ? controls.keymap : effectiveKeymap(overrides, isMac);
  const action = resolveKeymapAction(event, keymap, isMac);
  if (action === 'addFileSelection') return false;
  const closeFile = controls.onCloseFileKey ?? ((path: string) => onAction({ type: 'close', path }));
  const run = action === 'closeTab' ? () => closeFile(tabs.active!)
    : action === 'closeSessionTab' ? controls.onCloseSessionTab
    : action === 'reopenClosedTab' ? () => onAction({ type: 'reopen' })
    : action === 'quickOpen' || chord === 'Mod+T' ? onNew
    : action === 'prevTab' || chord === 'Mod+Shift+[' ? () => onAction({ type: 'step', delta: -1 })
    : action === 'nextTab' || chord === 'Mod+Shift+]' ? () => onAction({ type: 'step', delta: 1 })
    : null;
  if (!run || controls.shortcutsCurrent?.() === false) return false;
  event.preventDefault();
  event.stopPropagation();
  if (!event.repeat) run();
  return true;
}

export function FileTabsBar({ tabs, isMac, overrides, keymap, onAction, onNew, onTabSearch }: FileTabControls) {
  const strip = useRef<HTMLDivElement>(null);
  const { paths, active, closed } = tabs;
  const keys = useMemo(() => keymap?.isMac === isMac ? keymap.bindings : effectiveKeymap(overrides, isMac).bindings,
    [keymap, overrides, isMac]);
  const closeHint = keys.closeTab[0] ? formatChord(keys.closeTab[0], isMac) : '';
  const reopenHint = keys.reopenClosedTab[0] ? formatChord(keys.reopenClosedTab[0], isMac) : '';
  const newHint = formatChord('Mod+T', isMac);
  const focusActive = () => strip.current?.querySelector<HTMLElement>('[aria-selected=true]')?.focus();

  useLayoutEffect(() => {
    const current = strip.current?.querySelector<HTMLElement>('[aria-selected=true]');
    current?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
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
          { id: 'reopen', label: 'Reopen closed file', icon: RotateCcw, shortcut: reopenHint,
            enabled: closed.length > 0, onSelect: () => onAction({ type: 'reopen' }) },
        ] },
      ],
    });
  }

  return (
    <div className="file-tabs-bar">
      <div ref={strip} className="file-tabs" role="tablist" aria-label="Open files">
        {paths.map((path, index) => {
          const selected = path === active;
          const name = path.split('/').pop()!;
          const duplicated = paths.some((other) => other !== path && other.split('/').pop() === name);
          return (
            <div className="file-tab" key={path} data-selected={selected || undefined}
              onAuxClick={(event) => {
                if (event.button !== 1) return;
                event.preventDefault();
                onAction({ type: 'close', path });
              }}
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
                onClick={() => onAction({ type: 'open', path })}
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
        aria-label="Open another file" title={'Open another file ' + newHint}>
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
