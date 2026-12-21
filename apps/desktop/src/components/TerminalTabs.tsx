import { useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react';
import { Plus, SquareTerminal, X } from 'lucide-react';
import { TERMINAL_MAX_TABS, terminalTabTitle, terminalTabTooltip, type TerminalTab } from '../lib/terminal';

interface TerminalTabsProps {
  tabs: readonly TerminalTab[];
  active: number | null;
  shown: boolean;
  width: number;
  newTabShortcut?: string;
  newTabAria?: string;
  side: (key: number) => 'left' | 'right' | undefined;
  activate: (key: number) => void;
  close: (key: number) => void;
  create: () => void;
  move: (key: number, destination: number) => void;
}

interface Gesture {
  id: number;
  x: number;
  from: number;
  moved: boolean;
}

/** Reorder only the strip. The PTYs and xterm containers keep their original
 * keys and positions in the DOM. Pointer capture avoids native file-drop APIs. */
export function TerminalTabs({
  tabs, active, shown, width, newTabShortcut, newTabAria, side, activate, close, create, move,
}: TerminalTabsProps) {
  const strip = useRef<HTMLDivElement>(null);
  const drag = useRef<Gesture | null>(null);
  const skipClick = useRef(false);
  const refocus = useRef<HTMLButtonElement | null>(null);
  const [target, setTarget] = useState<number | null>(null);

  function cancel() {
    drag.current = null;
    setTarget(null);
  }

  useLayoutEffect(() => {
    const area = strip.current;
    if (!shown || !area) {
      cancel();
      return;
    }
    if (drag.current && !tabs.some((tab) => tab.key === drag.current?.from)) cancel();
    const button = refocus.current;
    refocus.current = null;
    if (button?.isConnected && document.activeElement === document.body) button.focus({ preventScroll: true });
    const tab = button?.closest('.terminal-tab') ?? area.querySelector('.terminal-tab.is-active');
    if (!tab) return;
    const bounds = tab.getBoundingClientRect();
    const viewport = area.getBoundingClientRect();
    const scale = area.clientWidth && viewport.width ? area.clientWidth / viewport.width : 1;
    if (bounds.left < viewport.left) area.scrollLeft += (bounds.left - viewport.left) * scale;
    else if (bounds.right > viewport.right) area.scrollLeft += (bounds.right - viewport.right) * scale;
  }, [active, shown, tabs, width]);

  function keyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.key === 'Escape' && drag.current) {
      cancel();
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.nativeEvent.isComposing) return;
    event.preventDefault();
    event.stopPropagation();
    const next = index + (event.key === 'ArrowRight' ? 1 : -1);
    if (event.altKey) {
      if (!tabs[next]) return;
      refocus.current = event.currentTarget;
      move(tabs[index].key, tabs[next].key);
    } else {
      activate(tabs[(next + tabs.length) % tabs.length].key);
    }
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
        const position = side(tab.key);
        return (
          <div key={tab.key} className={'terminal-tab' + (selected ? ' is-active' : '') +
            (tab.status === 'exited' ? ' is-exited' : tab.status === 'error' ? ' is-error' : '')}
            data-testid="terminal-tab" data-terminal-key={tab.key} data-status={tab.status}
            data-active={selected ? 'true' : 'false'} data-side={position}
            data-drop={target === tab.key ? index < originIndex ? 'before' : 'after' : undefined}>
            <button
              type="button"
              role="tab"
              id={'terminal-tab-' + tab.key}
              aria-selected={selected}
              aria-controls={'terminal-pane-' + tab.key}
              aria-keyshortcuts="Alt+ArrowLeft Alt+ArrowRight"
              className="terminal-tab-main"
              title={terminalTabTooltip(tab) + ' · Drag or use Alt+Left/Right to reorder'}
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
              {position ? (
                <span className="terminal-side-label">{position}</span>
              ) : (
                <SquareTerminal size={13} strokeWidth={1.8} aria-hidden="true" />
              )}
              <span className="terminal-tab-title">{terminalTabTitle(tab)}</span>
              {tab.status === 'exited' && <span className="terminal-tab-dot is-exited" aria-label="exited" />}
              {tab.status === 'error' && <span className="terminal-tab-dot is-error" aria-label="failed" />}
            </button>
            <button type="button" className="terminal-tab-close" aria-label={'Close ' + terminalTabTitle(tab)}
              title="Close terminal" data-testid="terminal-tab-close" onClick={() => close(tab.key)}>
              <X size={12} strokeWidth={2} aria-hidden="true" />
            </button>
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
