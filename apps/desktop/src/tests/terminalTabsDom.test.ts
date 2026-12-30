// @vitest-environment jsdom
import { act, createElement, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { TerminalTabs } from '../components/TerminalTabs';
import { canonicalSequence, effectiveKeymap } from '../lib/keymap';
import { createTerminalTab, type TerminalTab } from '../lib/terminal';
import { terminalTabIndex } from '../lib/terminalTabs';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe.each([false, true])('terminal tab shortcuts (Mac %s)', isMac => {
  const mod = { ctrlKey: !isMac, metaKey: isMac };
  const keymap = effectiveKeymap({}, isMac);
  function event(key: string, options: KeyboardEventInit = {}) {
    return new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
  }

  it('resolves platform positions, wraps and respects overrides, leaders and sequence strokes', () => {
    for (let i = 0; i < 8; i++) {
      expect(terminalTabIndex(event(String(i + 1), mod), keymap, 2, 8)).toBe(i);
    }
    expect(terminalTabIndex(event('9', mod), keymap, 2, 8)).toBe(7);
    expect(terminalTabIndex(event('0', mod), keymap, 2, 8)).toBeNull();
    expect(terminalTabIndex(event('2', { ctrlKey: isMac, metaKey: !isMac }), keymap, 2, 8)).toBeNull();
    expect(terminalTabIndex(event('ArrowRight', { ...mod, altKey: true }), keymap, 7, 8)).toBe(0);
    expect(terminalTabIndex(event('ArrowLeft', { ...mod, altKey: true }), keymap, 0, 8)).toBe(7);
    const custom = effectiveKeymap({
      prevTab: ['F4'], nextTab: ['F8', 'F7 F9'], terminalLeader: ['F3'],
      toggleFiles: ['Mod+Shift+['], toggleHome: ['Mod+Shift+]'],
    }, isMac);
    expect(canonicalSequence('F2 Mod+Shift+]', isMac)).toBeNull();
    expect(custom.byChord['Mod+Shift+]']).toBe('toggleHome');
    expect(custom.byChord['F7 F9']).toBe('nextTab');
    expect(terminalTabIndex(event('F7'), custom, 0, 3)).toBeNull();
    expect(terminalTabIndex(event('F9'), custom, 0, 3)).toBeNull();
    expect(terminalTabIndex(event('Tab', { ctrlKey: true }), custom, 0, 3)).toBeNull();
    expect(terminalTabIndex(event('F3'), custom, 0, 3)).toBeNull();
    expect(terminalTabIndex(event('F4'), custom, 0, 3)).toBe(2);
    expect(terminalTabIndex(event('F8'), custom, 0, 3)).toBe(1);
    for (const [key, code, expected] of [['{', 'BracketLeft', 2], ['}', 'BracketRight', 1]] as const) {
      const press = event(key, { ...mod, code, shiftKey: true });
      expect(terminalTabIndex(press, keymap, 0, 3)).toBe(expected);
      expect(terminalTabIndex(press, custom, 0, 3)).toBeNull();
      const rebound = effectiveKeymap({ prevTab: ['F7'], nextTab: ['F8'] }, isMac);
      expect(terminalTabIndex(press, rebound, 0, 3)).toBe(isMac ? null : expected);
      expect(terminalTabIndex(press, effectiveKeymap({ nextTab: [], prevTab: [] }, isMac), 0, 3)).toBeNull();
    }
  });

  it('retains focus on the selected tab, including errors, while keeping stale and editing gestures local', () => {
    const holder = document.createElement('section');
    const input = document.createElement('textarea');
    input.className = 'xterm-helper-textarea';
    const overlay = document.createElement('div');
    document.body.append(holder, input, overlay);
    const root = createRoot(holder);
    const tabs: TerminalTab[] = [
      { ...createTerminalTab(37), status: 'running', id: 'first' },
      { ...createTerminalTab(12), status: 'error', error: 'Unavailable' },
      { ...createTerminalTab(51), status: 'exited', id: 'last' },
    ];
    let current = true;
    const select = vi.fn(() => current);
    const activate = vi.fn();
    const move = vi.fn();
    const close = vi.fn();
    function Strip({ shown }: { shown: boolean }) {
      const [active, setActive] = useState(37);
      return createElement(TerminalTabs, {
        tabs, shown, active, width: 500, ringing: new Set<string>(), side: () => undefined,
        navigation: { keymap, select: tab => {
          if (!select()) return false;
          setActive(tab.key);
          return true;
        } },
        activate, close, create: vi.fn(), move, rename: vi.fn(), notice: vi.fn(),
      });
    }
    const render = (shown = true) => act(() => root.render(createElement(Strip, { shown })));
    const tab = (key: number) => holder.querySelector<HTMLButtonElement>('#terminal-tab-' + key)!;
    const press = (key: string, init: KeyboardEventInit = mod, target = document.activeElement!) => {
      const e = event(key, init);
      act(() => { target.dispatchEvent(e); });
      return e.defaultPrevented;
    };
    try {
      render();
      expect(tab(51).getAttribute('aria-keyshortcuts')).toContain(isMac ? 'Meta+3 Meta+9' : 'Control+3 Control+9');
      tab(37).focus();
      expect(press('2')).toBe(true);
      expect(document.activeElement).toBe(tab(12));
      expect(tab(12).getAttribute('aria-selected')).toBe('true');
      expect(press('9')).toBe(true);
      expect(document.activeElement).toBe(tab(51));
      expect(press('Tab', { ctrlKey: true })).toBe(true);
      expect(document.activeElement).toBe(tab(37));
      expect(press('Tab', { ctrlKey: true, shiftKey: true })).toBe(true);
      expect(document.activeElement).toBe(tab(51));
      expect(activate).not.toHaveBeenCalled();
      select.mockClear();
      expect(press('8')).toBe(true);
      expect(press('1', { ...mod, repeat: true })).toBe(true);
      expect(press('1', { ...mod, isComposing: true })).toBe(false);
      expect(press('1', { ...mod, keyCode: 229 })).toBe(false);
      const altGr = event('1', mod);
      Object.defineProperty(altGr, 'getModifierState', { value: (name: string) => name === 'AltGraph' });
      tab(51).dispatchEvent(altGr);
      expect(altGr.defaultPrevented).toBe(false);
      overlay.setAttribute('aria-modal', 'true');
      press('1');
      overlay.removeAttribute('aria-modal');
      holder.setAttribute('inert', '');
      press('1');
      holder.removeAttribute('inert');
      render(false);
      press('1');
      render();
      input.focus();
      expect(press('1')).toBe(false);
      press('1', mod, tab(51));
      expect(document.activeElement).toBe(input);
      expect(select).not.toHaveBeenCalled();
      tab(51).focus();
      current = false;
      press('1');
      expect(select).toHaveBeenCalledOnce();
      expect(document.activeElement).toBe(tab(51));
      current = true;
      press('ArrowLeft', { altKey: true });
      expect(move).toHaveBeenCalledExactlyOnceWith(51, 12);
      press('ArrowRight', {});
      expect(activate).toHaveBeenCalledExactlyOnceWith(37);
      press('F2', {});
      const name = holder.querySelector('input')!;
      expect(document.activeElement).toBe(name);
      press('1');
      expect(document.activeElement).toBe(name);
      expect(select).toHaveBeenCalledOnce();
      expect(close).not.toHaveBeenCalled();
    } finally {
      act(() => root.unmount());
      holder.remove();
      input.remove();
      overlay.remove();
    }
  });
});
