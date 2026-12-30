// @vitest-environment jsdom
import { act, createElement, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { TerminalTabs } from '../components/TerminalTabs';
import { effectiveKeymap } from '../lib/keymap';
import { createTerminalTab, type TerminalTab } from '../lib/terminal';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it.each([false, true])('keeps arrows, Home and End on the live terminal strip (Mac %s)', isMac => {
  const host = document.createElement('section');
  const shell = document.createElement('textarea');
  const overlay = document.createElement('div');
  document.body.append(host, shell, overlay);
  const root = createRoot(host);
  const tabs: TerminalTab[] = [
    { ...createTerminalTab(37), status: 'running', id: 'first' },
    { ...createTerminalTab(12), status: 'error', error: 'Unavailable' },
    { ...createTerminalTab(51), status: 'exited', id: 'last' },
  ];
  const keymap = effectiveKeymap({ nextTab: ['F8'] }, isMac);
  const activate = vi.fn(() => shell.focus());
  const move = vi.fn();
  let current = true;
  const select = vi.fn((tab: TerminalTab) => current && tabs.includes(tab));
  function Strip({ shown }: { shown: boolean }) {
    const [active, setActive] = useState(51);
    return createElement(TerminalTabs, {
      tabs, shown, active, width: 220, ringing: new Set<string>(), side: () => undefined,
      navigation: { keymap, rovingFocus: true, select: tab => {
        if (!select(tab)) return false;
        setActive(tab.key);
        return true;
      } },
      activate, close: vi.fn(), create: vi.fn(), move, rename: vi.fn(), notice: vi.fn(),
    });
  }
  const render = (shown = true) => act(() => root.render(createElement(Strip, { shown })));
  const tab = (id: number) => host.querySelector<HTMLButtonElement>('#terminal-tab-' + id)!;
  const press = (key: string, init: KeyboardEventInit = {}, target = document.activeElement!) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
    act(() => { target.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const selected = (id: number) => {
    expect(tab(id).getAttribute('aria-selected')).toBe('true');
    expect(document.activeElement).toBe(tab(id));
  };
  try {
    render();
    tab(51).focus();
    expect(press('ArrowLeft', { altKey: true })).toBe(true);
    expect(move).toHaveBeenCalledExactlyOnceWith(51, 12);
    for (const [key, id] of [
      ['ArrowRight', 37], ['ArrowRight', 12], ['ArrowRight', 51],
      ['Home', 37], ['ArrowLeft', 51], ['ArrowLeft', 12], ['End', 51], ['F8', 37],
    ] as const) {
      expect(press(key)).toBe(true);
      selected(id);
    }
    expect(select).toHaveBeenCalledTimes(8);
    select.mockClear();
    expect(press('ArrowRight', { isComposing: true })).toBe(false);
    expect(press('End', { keyCode: 229 })).toBe(false);
    expect(press('Home', { shiftKey: true })).toBe(false);
    expect(press('End', { repeat: true })).toBe(true);
    expect(press('ArrowRight', { repeat: true })).toBe(true);
    overlay.setAttribute('aria-modal', 'true');
    press('ArrowLeft');
    overlay.removeAttribute('aria-modal');
    host.setAttribute('inert', '');
    press('End');
    host.removeAttribute('inert');
    render(false);
    press('ArrowRight');
    render();
    shell.focus();
    press('ArrowRight', {}, tab(37));
    expect(document.activeElement).toBe(shell);
    expect(select).not.toHaveBeenCalled();
    tab(37).focus();
    current = false;
    expect(press('ArrowRight')).toBe(true);
    selected(37);
    expect(select).toHaveBeenCalledExactlyOnceWith(tabs[1]);
    current = true;
    press('F2');
    const name = host.querySelector('input')!;
    press('End');
    press('ArrowRight');
    expect(document.activeElement).toBe(name);
    expect(select).toHaveBeenCalledOnce();
    expect(activate).not.toHaveBeenCalled();
    press('Escape');
    selected(37);
    act(() => tab(37).click());
    expect(activate).toHaveBeenCalledExactlyOnceWith(37);
    expect(document.activeElement).toBe(shell);
  } finally {
    act(() => root.unmount());
    host.remove();
    shell.remove();
    overlay.remove();
  }
});
