import { useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { ArrowLeftRight, Columns2, PanelLeft, Plus, SquareTerminal } from 'lucide-react';
import {
  TERMINAL_MAX_TABS, terminalTabTitle, terminalTabTooltip, type TerminalTab,
} from '../lib/terminal';
import { placeComposerMenu } from '../lib/composerPopover';
import { TERMINAL_DIVIDER, type TerminalSplitLayout } from '../lib/terminalSplit';

export type TerminalSplitAction = number | 'new' | 'swap' | 'single' | 'other';

interface SplitButtonProps {
  active: number;
  tabs: readonly TerminalTab[];
  split: boolean;
  compact: boolean;
  onChoose: (action: TerminalSplitAction) => void;
}

/** A split always names its second tab. Opening this menu has no PTY side effects. */
export function TerminalSplitButton({ active, tabs, split, compact, onChoose }: SplitButtonProps) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const label = split ? 'Manage split terminals' : 'Split terminal';
  const hint = compact ? 'Widen the terminal panel for side-by-side terminals' : label;

  useLayoutEffect(() => {
    const element = menu.current;
    const anchor = button.current;
    if (!element || !anchor || !open) return;
    const position = placeComposerMenu(anchor, {
      align: 'end', preferredWidth: split ? 224 : 268, estimatedHeight: element.scrollHeight, maxHeight: 380,
    }, 'frame');
    element.style.left = position.left + 'px';
    element.style.width = position.width + 'px';
    element.style.maxHeight = position.maxHeight + 'px';
    if ('top' in position) element.style.top = position.top + 'px';
    else element.style.bottom = (position.bottom ?? 8) + 'px';
    element.querySelector<HTMLButtonElement>('button:enabled')?.focus({ preventScroll: true });
    const close = () => setOpen(false);
    const outside = (event: Event) => {
      if (event.target instanceof Node && !element.contains(event.target) && !anchor.contains(event.target)) close();
    };
    window.addEventListener('pointerdown', outside, true);
    window.addEventListener('focusin', outside, true);
    window.addEventListener('blur', close);
    window.addEventListener('resize', close);
    return () => {
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('focusin', outside, true);
      window.removeEventListener('blur', close);
      window.removeEventListener('resize', close);
    };
  }, [open, split]);

  const choose = (action: TerminalSplitAction) => {
    setOpen(false);
    onChoose(action);
  };

  function navigate(event: KeyboardEvent<HTMLDivElement>) {
    const key = event.key;
    if (key === 'Escape' || key === 'Tab') {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      button.current?.focus();
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(key)) return;
    event.preventDefault();
    event.stopPropagation();
    const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>('button:enabled'));
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    const next = key === 'Home' ? 0 : key === 'End' ? items.length - 1
      : (current + (key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
    items[next]?.focus();
  }

  return (
    <>
      <button type="button" ref={button} className="terminal-panel-action"
        aria-label={label} aria-haspopup="menu" aria-expanded={open} aria-pressed={split}
        title={hint} disabled={compact && !split} data-testid="terminal-split-button"
        onClick={() => setOpen((value) => !value)}>
        <Columns2 size={15} strokeWidth={1.9} aria-hidden="true" />
      </button>
      {open && (
        <div ref={menu} className="terminal-context-menu terminal-split-menu"
          role="menu" aria-label={label} onKeyDown={navigate}>
          {split ? (
            <>
              <button type="button" role="menuitem" className="terminal-menu-item" onClick={() => choose('other')}>
                <SquareTerminal size={14} aria-hidden="true" /> Focus other terminal
              </button>
              <button type="button" role="menuitem" className="terminal-menu-item" disabled={compact}
                onClick={() => choose('swap')}>
                <ArrowLeftRight size={14} aria-hidden="true" /> Swap sides
              </button>
              <button type="button" role="menuitem" className="terminal-menu-item" onClick={() => choose('single')}>
                <PanelLeft size={14} aria-hidden="true" /> Single pane
              </button>
              {compact && <span className="terminal-split-caption">{hint}</span>}
            </>
          ) : (
            <>
              {tabs.length > 1 && <span className="terminal-split-caption">Show on the right</span>}
              {tabs.map((tab, index) => tab.key === active ? null : (
                <button type="button" role="menuitem" key={tab.key}
                  className="terminal-menu-item terminal-split-choice"
                  title={terminalTabTooltip(tab)} onClick={() => choose(tab.key)}>
                  <SquareTerminal size={14} aria-hidden="true" />
                  <span>
                    <strong>{index + 1}. {terminalTabTitle(tab)}</strong>
                    <small>{tab.cwd}</small>
                  </span>
                </button>
              ))}
              {tabs.length > 1 && <div className="terminal-menu-separator" role="separator" />}
              <button type="button" role="menuitem" className="terminal-menu-item" disabled={tabs.length >= TERMINAL_MAX_TABS}
                data-testid="terminal-split-new" onClick={() => choose('new')}>
                <Plus size={14} aria-hidden="true" /> New terminal on the right
              </button>
            </>
          )}
        </div>
      )}
    </>
  );
}

interface DividerProps {
  layout: TerminalSplitLayout;
  preferred: number;
  change: (ratio: number) => void;
}

export function TerminalDivider({ layout, preferred, change }: DividerProps) {
  const drag = useRef<{ id: number; offset: number; original: number } | null>(null);
  const cancel = () => {
    if (drag.current) change(drag.current.original);
    drag.current = null;
  };
  return (
    <div className="terminal-divider" tabIndex={0} role="separator" aria-label="Resize terminal panes"
      aria-orientation="vertical" aria-valuemin={layout.min} aria-valuemax={layout.max}
      aria-valuenow={layout.left}
      aria-valuetext={Math.round(layout.left / layout.available * 100) + '% left'}
      style={{ width: TERMINAL_DIVIDER }}
      title="Drag or use Left and Right to resize · double-click to reset"
      onKeyDown={(event) => {
        const step = event.shiftKey ? 4 : 24;
        switch (event.key) {
          case 'ArrowLeft': change(layout.ratio(layout.left - step)); break;
          case 'ArrowRight': change(layout.ratio(layout.left + step)); break;
          case 'Home': change(layout.ratio(layout.min)); break;
          case 'End': change(layout.ratio(layout.max)); break;
          case 'Enter': change(0.5); break;
          case 'Escape': cancel(); break;
          default: return;
        }
        event.preventDefault();
        event.stopPropagation();
      }}
      onDoubleClick={() => change(0.5)}
      onPointerDown={(event) => {
        if (event.button !== 0 || drag.current) return;
        event.preventDefault();
        event.currentTarget.focus({ preventScroll: true });
        event.currentTarget.setPointerCapture(event.pointerId);
        drag.current = {
          id: event.pointerId, original: preferred,
          offset: event.clientX - event.currentTarget.getBoundingClientRect().left,
        };
      }}
      onPointerMove={(event) => {
        const start = drag.current;
        if (!start || start.id !== event.pointerId) return;
        const parent = event.currentTarget.parentElement;
        if (!parent) return;
        // The pointer and bounds are physical viewport coordinates. Convert
        // them to logical CSS pixels before applying the draggable limits.
        const bounds = parent.getBoundingClientRect();
        if (bounds.width > 0) {
          const pixels = (event.clientX - bounds.left - start.offset) * parent.clientWidth / bounds.width;
          change(layout.ratio(pixels));
        }
      }}
      onPointerUp={(event) => { if (drag.current?.id === event.pointerId) drag.current = null; }}
      onPointerCancel={(event) => { if (drag.current?.id === event.pointerId) cancel(); }}
      onLostPointerCapture={(event) => { if (drag.current?.id === event.pointerId) cancel(); }}
    />
  );
}
