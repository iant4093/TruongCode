import { useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { Bell, Pencil, Plus, RotateCcw, SquareTerminal, X } from 'lucide-react';
import { TERMINAL_MAX_TABS, terminalLabel, terminalTabTitle, terminalTabTooltip, type TerminalTab } from '../lib/terminal';
import type { EffectiveKeymap } from '../lib/keymap';
import { blockedOverlay } from '../lib/shortcutSequence';
import { terminalTabIndex, terminalTabShortcuts } from '../lib/terminalTabs';
import { getContextMenuRequest, hideContextMenu, showContextMenu, useActiveContextMenu } from './ContextMenu';

interface TerminalTabsProps {
  tabs: readonly TerminalTab[];
  ringing: ReadonlySet<string>;
  active: number | null;
  shown: boolean;
  width: number;
  newTabShortcut?: string;
  newTabAria?: string;
  side: (key: number) => 'left' | 'right' | undefined;
  activate: (key: number) => void;
  navigation?: {
    keymap: EffectiveKeymap;
    select: (tab: TerminalTab) => boolean;
    /** The panel can select a tab without giving keyboard focus to its shell. */
    rovingFocus?: boolean;
  };
  canUseTabMenu?: () => boolean;
  close: (key: number) => void;
  create: () => void;
  move: (key: number, destination: number) => void;
  rename: (key: number, label: string) => void;
  notice: (text: string | null) => void;
}

interface Gesture {
  id: number;
  x: number;
  from: number;
  moved: boolean;
}

const NAME_HINT = 'Use up to 64 characters without line breaks or control characters.';

function TerminalName({
  tab, finish, notice,
}: {
  tab: TerminalTab;
  finish: (value: string | null, restore: boolean) => void;
  notice: TerminalTabsProps['notice'];
}) {
  const input = useRef<HTMLInputElement>(null);
  const initial = useRef(terminalTabTitle(tab));
  const ended = useRef(false);
  const [invalid, setInvalid] = useState(false);
  useLayoutEffect(() => {
    input.current?.focus({ preventScroll: true });
    input.current?.select();
  }, []);
  function submit(value: string | null, restore: boolean) {
    if (ended.current) return;
    const next = value === null ? null : terminalLabel(value);
    if (value !== null && next === null) {
      notice(NAME_HINT);
      if (restore) {
        setInvalid(true);
        return;
      }
    }
    ended.current = true;
    finish(value === initial.current ? null : next, restore);
  }
  return (
    <div className="terminal-name" role="group" aria-label="Rename terminal" id={'terminal-tab-' + tab.key}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) submit(input.current?.value ?? null, false);
      }}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.nativeEvent.isComposing || event.keyCode === 229) return;
        if (event.key === 'Escape') {
          event.preventDefault();
          submit(null, true);
        } else if (event.key === 'Enter' && event.target === input.current) {
          event.preventDefault();
          submit(input.current.value, true);
        }
      }}>
      <input ref={input} type="text" defaultValue={initial.current} aria-label="Terminal name"
        title="Leave blank to restore the shell title" placeholder="Shell title"
        aria-invalid={invalid} spellCheck={false} autoComplete="off" autoCapitalize="off"
        onChange={() => {
          if (invalid) {
            setInvalid(false);
            notice(null);
          }
        }}
        onPaste={(event) => {
          const text = event.clipboardData.getData('text/plain');
          if (terminalLabel(text) === null) {
            event.preventDefault();
            notice(NAME_HINT);
          }
        }}
      />
      <button type="button" className="terminal-tab-close" aria-label="Reset terminal name"
        title="Restore the shell title" onMouseDown={(event) => event.preventDefault()}
        onClick={() => submit('', true)}>
        <RotateCcw size={12} strokeWidth={2} aria-hidden="true" />
      </button>
    </div>
  );
}

/** Reorder only the strip. The PTYs and xterm containers keep their original
 * keys and positions in the DOM. Pointer capture avoids native file-drop APIs. */
export function TerminalTabs({
  tabs, ringing, active, shown, width, newTabShortcut, newTabAria, side, activate, navigation, canUseTabMenu,
  close, create, move, rename, notice,
}: TerminalTabsProps) {
  const strip = useRef<HTMLDivElement>(null);
  const drag = useRef<Gesture | null>(null);
  const skipClick = useRef(false);
  const refocus = useRef<number | null>(null);
  const previousActive = useRef<number | null>(null);
  const [target, setTarget] = useState<number | null>(null);
  const [editing, setEditing] = useState<number | null>(null);

  const request = useActiveContextMenu();
  const menu = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (request?.id !== menu.current) menu.current = null;
  }, [request]);
  useLayoutEffect(() => () => {
    if (getContextMenuRequest()?.id === menu.current) hideContextMenu();
    menu.current = null;
  }, [active, tabs, shown, editing, canUseTabMenu]);

  function showTabMenu(tab: TerminalTab, anchor: HTMLButtonElement, x = 0, y = 0) {
    const current = () => shown && !document.hidden && anchor.isConnected && strip.current?.contains(anchor) &&
      !anchor.closest('[hidden],[inert],[aria-hidden="true"]') && !document.querySelector('[aria-modal="true"],dialog[open]') &&
      (!canUseTabMenu || canUseTabMenu());
    if (!current() || drag.current?.moved) return;
    cancel();
    if (x === 0 && y === 0) {
      const rect = anchor.getBoundingClientRect();
      x = rect.left + 12;
      y = rect.bottom;
    }
    // The shared menu dismisses before calling an action. Consume the
    // original request once. Never retarget a stale Close by tab position.
    function take() {
      if (menu.current !== id || getContextMenuRequest() || !current()) return false;
      menu.current = null;
      return true;
    }
    const id = showContextMenu({
      x, y, anchor, width: 208, estimatedHeight: 108, menuId: 'terminal-tab-actions',
      label: 'Terminal actions for ' + terminalTabTitle(tab),
      header: { title: terminalTabTitle(tab) },
      restoreFocus() {
        if (take()) anchor.focus({ preventScroll: true });
      },
      sections: [{ id: 'tab', items: [
        { id: 'terminal-rename', label: 'Rename', icon: Pencil, shortcut: 'F2',
          onSelect() { if (take()) edit(tab.key); } },
        { id: 'terminal-close', label: 'Close terminal', icon: X, danger: true,
          onSelect() {
            if (!take()) return;
            if (active !== tab.key) refocus.current = active;
            close(tab.key);
          } },
      ] }],
    });
    menu.current = id;
  }

  function edit(key: number) {
    cancel();
    setEditing(key);
  }

  function cancel() {
    drag.current = null;
    setTarget(null);
  }

  useLayoutEffect(() => {
    const area = strip.current;
    const changed = previousActive.current !== active;
    previousActive.current = shown ? active : null;
    const restore = refocus.current;
    refocus.current = null;
    if (editing !== null && (!shown || !tabs.some((tab) => tab.key === editing))) setEditing(null);
    if (!shown || !area) {
      cancel();
      return;
    }
    if (drag.current && !tabs.some((tab) => tab.key === drag.current?.from)) cancel();
    if (restore !== null && !changed && document.activeElement === document.body && !document.hidden &&
        !area.closest('[hidden],[inert],[aria-hidden="true"]') && !document.querySelector(blockedOverlay + ',dialog[open]')) {
      area.querySelector<HTMLButtonElement>('#terminal-tab-' + restore)?.focus({ preventScroll: true });
    }
    // An inactive tab can own the keyboard after a rename. Keep that row
    // visible across resizes and status updates until selection changes.
    const focused = !changed && area.contains(document.activeElement) ? document.activeElement : null;
    const tab = area.querySelector('.terminal-name')?.parentElement ?? focused?.closest('.terminal-tab') ??
      area.querySelector('.terminal-tab.is-active');
    if (!tab) return;
    const bounds = tab.getBoundingClientRect();
    const viewport = area.getBoundingClientRect();
    const scale = area.clientWidth && viewport.width ? area.clientWidth / viewport.width : 1;
    if (bounds.left < viewport.left) area.scrollLeft += (bounds.left - viewport.left) * scale;
    else if (bounds.right > viewport.right) area.scrollLeft += (bounds.right - viewport.right) * scale;
  }, [active, editing, shown, tabs, width]);

  function keyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
        event.getModifierState('AltGraph')) return;
    if (event.key === (event.shiftKey ? 'F10' : 'ContextMenu') && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat && event.currentTarget === document.activeElement) showTabMenu(tabs[index], event.currentTarget);
      return;
    }
    if (event.key === 'F2' && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) edit(tabs[index].key);
      return;
    }
    if (event.key === 'Escape' && drag.current) {
      cancel();
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    const plain = !event.ctrlKey && !event.metaKey && !event.shiftKey;
    const arrow = plain && (event.key === 'ArrowLeft' || event.key === 'ArrowRight');
    const adjacent = index + (event.key === 'ArrowRight' ? 1 : -1);
    if (arrow && (event.altKey || !navigation?.rovingFocus)) {
      event.preventDefault();
      event.stopPropagation();
      if (event.altKey) {
        if (!tabs[adjacent]) return;
        refocus.current = tabs[index].key;
        move(tabs[index].key, tabs[adjacent].key);
      } else {
        activate(tabs[(adjacent + tabs.length) % tabs.length].key);
      }
      return;
    }
    if (!navigation) return;
    const selected = tabs.findIndex(tab => tab.key === active);
    const edge = navigation.rovingFocus && plain && !event.altKey && (event.key === 'Home' || event.key === 'End');
    const next = arrow ? (adjacent + tabs.length) % tabs.length
      : edge ? (event.key === 'Home' ? 0 : tabs.length - 1)
      : terminalTabIndex(event.nativeEvent, navigation.keymap, selected, tabs.length);
    if (next === null) return;
    event.preventDefault();
    event.stopPropagation();
    const origin = event.currentTarget;
    const target = tabs[next];
    if (!shown || selected < 0 || !target || event.repeat || editing !== null || drag.current ||
        origin !== event.target || origin !== document.activeElement || !origin.isConnected || document.hidden ||
        origin.closest('[hidden],[inert],[aria-hidden="true"]') || document.querySelector(blockedOverlay + ',dialog[open]')) return;
    const button = strip.current?.querySelector<HTMLButtonElement>('#terminal-tab-' + target.key);
    if (button && navigation.select(target) && document.activeElement === origin) button.focus({ preventScroll: true });
  }

  function destination(event: PointerEvent<HTMLButtonElement>) {
    const tab = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>('.terminal-tab');
    if (!tab || tab.parentElement !== strip.current) return null;
    const key = Number(tab.dataset.terminalKey);
    return key === drag.current?.from ? null : key;
  }

  const originIndex = tabs.findIndex((tab) => tab.key === drag.current?.from);
  return (
    <div className="terminal-tabs" role="tablist" aria-label="Terminals" ref={strip}>
      {tabs.map((tab, index) => {
        const selected = tab.key === active;
        const bell = shown && tab.id !== null && ringing.has(tab.id);
        const position = side(tab.key);
        return (
          <div key={tab.key} className={'terminal-tab' + (selected ? ' is-active' : '') +
            (tab.status === 'exited' ? ' is-exited' : tab.status === 'error' ? ' is-error' : '')}
            data-testid="terminal-tab" data-terminal-key={tab.key} data-status={tab.status}
            data-active={selected ? 'true' : 'false'} data-side={position}
            data-drop={target === tab.key ? index < originIndex ? 'before' : 'after' : undefined}>
            {editing === tab.key ? (
              <TerminalName tab={tab} notice={notice} finish={(value, restore) => {
                if (value !== null) rename(tab.key, value);
                if (restore) refocus.current = tab.key;
                setEditing(null);
              }} />
            ) : (
              <>
                <button
                  type="button"
                  role="tab"
                  id={'terminal-tab-' + tab.key}
                  aria-selected={selected}
                  aria-description={bell ? 'Terminal bell' : undefined}
                  aria-controls={'terminal-pane-' + tab.key}
                  aria-keyshortcuts={terminalTabShortcuts(index, tabs.length, navigation?.keymap)}
                  className="terminal-tab-main"
                  title={terminalTabTooltip(tab) + ' · Double-click or F2 to rename · Drag or Alt+Left/Right to reorder'}
                  onDoubleClick={() => edit(tab.key)}
                  aria-haspopup="menu"
                  onContextMenu={(event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    showTabMenu(tab, event.currentTarget, event.clientX, event.clientY);
                  }}
                  tabIndex={selected ? 0 : -1}
                  onKeyDown={(event) => keyDown(event, index)}
                  onPointerDown={(event) => {
                    if (event.button !== 0 || drag.current) return;
                    skipClick.current = false;
                    drag.current = { id: event.pointerId, from: tab.key, x: event.clientX, moved: false };
                    event.currentTarget.setPointerCapture(event.pointerId);
                  }}
                  onPointerMove={(event) => {
                    const gesture = drag.current;
                    if (!gesture || event.pointerId !== gesture.id) return;
                    if (!gesture.moved && Math.abs(event.clientX - gesture.x) < 5) return;
                    skipClick.current = true;
                    gesture.moved = true;
                    setTarget(destination(event));
                  }}
                  onPointerUp={(event) => {
                    const gesture = drag.current;
                    if (!gesture || gesture.id !== event.pointerId) return;
                    const to = gesture.moved ? destination(event) : null;
                    cancel();
                    if (to !== null && gesture.from === tab.key) move(tab.key, to);
                  }}
                  onLostPointerCapture={cancel}
                  onPointerCancel={cancel}
                  onClick={(event) => {
                    if (!skipClick.current || event.detail === 0) activate(tab.key);
                  }}
                >
                  <span className="terminal-tab-leading" data-bell={bell || undefined}>
                    {position ? (
                      <span className="terminal-side-label">{position}</span>
                    ) : (
                      <SquareTerminal size={13} strokeWidth={1.8} aria-hidden="true" />
                    )}
                    {bell && <Bell className="terminal-bell" size={13} strokeWidth={2} aria-hidden="true" />}
                  </span>
                  <span className="terminal-tab-title">{terminalTabTitle(tab)}</span>
                  {tab.status === 'exited' && <span className="terminal-tab-dot is-exited" aria-label="exited" />}
                  {tab.status === 'error' && <span className="terminal-tab-dot is-error" aria-label="failed" />}
                </button>
                <button type="button" className="terminal-tab-close" aria-label={'Close ' + terminalTabTitle(tab)}
                  title="Close terminal" data-testid="terminal-tab-close" onClick={(event) => {
                    // Some WebViews leave focus on the body after a pointer click.
                    if (!selected && (document.activeElement === event.currentTarget ||
                        (event.detail > 0 && document.activeElement === document.body))) refocus.current = active;
                    close(tab.key);
                  }}>
                  <X size={12} strokeWidth={2} aria-hidden="true" />
                </button>
              </>
            )}
          </div>
        );
      })}
      <button type="button" className="terminal-new-tab" aria-label="New terminal"
        title={newTabShortcut ? 'New terminal (' + newTabShortcut + ')' : 'New terminal'}
        aria-keyshortcuts={newTabAria} disabled={tabs.length >= TERMINAL_MAX_TABS}
        data-testid="terminal-new-tab" onClick={create}>
        <Plus size={14} strokeWidth={2} aria-hidden="true" />
      </button>
    </div>
  );
}
