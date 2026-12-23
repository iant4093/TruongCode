// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { effectiveKeymap, type EffectiveKeymap } from '../lib/keymap';
import { ThemePresets } from '../components/ThemePreview';
import { APPEARANCE_CHANGE_EVENT, applyPreferencesToDocument, DEFAULT_PREFERENCES, PREFS_STORAGE_KEY } from '../lib/preferences';
import { startThemePreview } from '../lib/themePreview';
import type { ThemePresetId } from '../lib/themes';

const apply = vi.fn();
const trigger = '[aria-label="Preview themes"]';
const list = '[aria-label="Theme preview"]';
const data = document.documentElement.dataset;
let host: HTMLDivElement;
let root: Root;
const one = (selector: string) => host.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(() => one(selector).click());
const render = (owner = 'main', disabled = false, pickerKeymap?: EffectiveKeymap) => act(() => {
  root.render(createElement(StrictMode, {}, createElement(ThemePresets, {
    owner, saved: 'default', disabled, pickerKeymap, onApply: apply,
  })));
});
const press = (key: string, options: KeyboardEventInit = {}) => act(() => {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
    key, bubbles: true, cancelable: true, ...options,
  }));
});
const hover = (index: number, pointerType = 'mouse') => act(() => {
  const event = new MouseEvent('pointermove', { bubbles: true });
  Object.defineProperty(event, 'pointerType', { value: pointerType });
  host.querySelectorAll('[role=option]')[index].dispatchEvent(event);
});
const tick = (time: number) => act(() => { vi.advanceTimersByTime(time); });

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.useFakeTimers();
  apply.mockReset();
  applyPreferencesToDocument({ ...DEFAULT_PREFERENCES, colorScheme: 'dark' });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  render();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  delete data.themePreset;
  delete data.resolvedScheme;
});

it('leaves native preset radios intact and renders temporary selection only inside explicit preview', () => {
  click('[data-theme-option="graphite"]');
  expect(apply).toHaveBeenCalledExactlyOnceWith('graphite');
  apply.mockClear();
  click(trigger);
  expect(document.activeElement).toBe(one(list));
  expect(host.querySelectorAll('[role=option]')).toHaveLength(4);
  expect(one('input[type=radio]')).toBeNull();
  press('ArrowDown');
  expect(data.themePreset).toBe('midnight');
  press('End');
  expect(data.themePreset).toBe('warm');
  press('ArrowRight');
  expect(data.themePreset).toBe('default');
  press('ArrowUp');
  press('ArrowLeft');
  expect(data.themePreset).toBe('graphite');
  expect(one(list).getAttribute('aria-activedescendant')).toBe(one('[aria-selected=true]').id);
  expect(one('.theme-preview-actions button').textContent).toBe('Apply Graphite');
  press('Home', { isComposing: true });
  press('Escape', { keyCode: 229 });
  press('ArrowLeft', { ctrlKey: true });
  press('ArrowRight', { metaKey: true });
  press('Enter', { repeat: true });
  expect(data.themePreset).toBe('graphite');
  expect(apply).not.toHaveBeenCalled();
  press('Escape');
  expect(data.themePreset).toBe('default');
  expect(document.activeElement).toBe(one(trigger));
  expect(one('input:checked').getAttribute('value')).toBe('default');
  expect(apply).not.toHaveBeenCalled();
});

it.each(['MacIntel', 'Win32', 'Linux'])('scopes popover shortcuts to the focused list on %s', platform => {
  vi.stubGlobal('navigator', { platform, userAgent: platform });
  click(trigger);
  const key = (name: string, mods: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ctrlKey: true, ...mods });
    act(() => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(key('n', { altKey: true })).toBe(false);
  expect(key('n', { isComposing: true })).toBe(false);
  expect(key('p', { metaKey: true })).toBe(false);
  expect(key('n')).toBe(platform === 'MacIntel');
  expect(data.themePreset).toBe(platform === 'MacIntel' ? 'midnight' : 'default');
  expect(key('P', { shiftKey: true })).toBe(platform === 'MacIntel');
  expect(data.themePreset).toBe('default');
  act(() => one('.theme-preview-actions button').focus());
  expect(key('n')).toBe(false);
  expect(apply).not.toHaveBeenCalled();
});

it('immediately drops physical and logical aliases reserved by a new workbench binding', () => {
  render('main', false, effectiveKeymap({}, true));
  click(trigger);
  press('n', { ctrlKey: true });
  expect(data.themePreset).toBe('midnight');
  render('main', false, effectiveKeymap({ quickOpen: ['Ctrl+P', 'Ctrl+Shift+N'] }, true));
  expect(one(list).getAttribute('aria-keyshortcuts')).toBe('Control+N Control+Shift+P');
  press('N', { ctrlKey: true, shiftKey: true });
  press('n', { ctrlKey: true, code: 'KeyP' });
  press('p', { ctrlKey: true });
  expect(data.themePreset).toBe('midnight');
  press('π', { ctrlKey: true, code: 'KeyP', shiftKey: true });
  expect(data.themePreset).toBe('default');
  expect(apply).not.toHaveBeenCalled();
});

it('waits for intentional hover, settles only the latest target and cancels pending timers on exit', () => {
  click(trigger);
  hover(3, 'touch');
  tick(250);
  expect(data.themePreset).toBe('default');
  hover(1);
  tick(90);
  hover(1);
  tick(89);
  expect(data.themePreset).toBe('default');
  tick(1);
  expect(data.themePreset).toBe('midnight');
  hover(2);
  tick(20);
  hover(3);
  tick(34);
  expect(data.themePreset).toBe('midnight');
  tick(1);
  expect(data.themePreset).toBe('warm');
  hover(2);
  press('Home');
  tick(50);
  expect(data.themePreset).toBe('default');
  hover(2);
  click('.theme-preview-actions button:last-child');
  tick(300);
  expect(data.themePreset).toBe('default');
  expect(document.activeElement).toBe(one(trigger));
  expect(apply).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it.each(['blur', 'focus', 'pointer', 'hidden', 'storage', 'owner', 'busy', 'unmount'])(
  'cancels the pending selection on %s without saving, restoring focus to a stale control or reviving on a new owner',
  reason => {
    const other = document.createElement('button');
    document.body.append(other);
    click(trigger);
    press('End');
    hover(2);
    const old = one('.theme-preview-actions button');
    expect(data.themePreset).toBe('warm');
    act(() => {
      if (reason === 'owner') render('different tab or chat');
      if (reason === 'busy') render('main', true);
      if (reason === 'focus') other.focus();
      if (reason === 'pointer') other.dispatchEvent(new Event('pointerdown', { bubbles: true }));
      if (reason === 'hidden') document.dispatchEvent(new Event('visibilitychange'));
      if (reason === 'blur') window.dispatchEvent(new Event('blur'));
      if (reason === 'storage') window.dispatchEvent(new StorageEvent('storage', { key: PREFS_STORAGE_KEY }));
      if (reason === 'unmount') root.render(null);
    });
    tick(250);
    expect(one(list)).toBeNull();
    expect(data.themePreset).toBe('default');
    if (reason === 'focus') expect(document.activeElement).toBe(other);
    render();
    act(() => old.click());
    expect(apply).not.toHaveBeenCalled();
    expect(one(list)).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
    other.remove();
  },
);

it('rolls back an unacknowledged change and keeps a synchronous commit without duplicate repaints', () => {
  click(trigger);
  press('End');
  press('Enter');
  expect(apply).toHaveBeenCalledExactlyOnceWith('warm');
  expect(data.themePreset).toBe('default');
  apply.mockImplementation((themePreset: ThemePresetId) =>
    applyPreferencesToDocument({ ...DEFAULT_PREFERENCES, colorScheme: 'dark', themePreset }));
  click(trigger);
  const paint = vi.fn();
  window.addEventListener(APPEARANCE_CHANGE_EVENT, paint);
  try {
    click('[role=option]:nth-child(2)');
    expect(apply).toHaveBeenCalledTimes(1);
    expect(data.themePreset).toBe('midnight');
    click('.theme-preview-actions button');
    expect(apply).toHaveBeenCalledTimes(2);
    expect(apply).toHaveBeenLastCalledWith('midnight');
    expect(paint).toHaveBeenCalledTimes(1);
    expect(data.themePreset).toBe('midnight');
    expect(document.activeElement).toBe(one(trigger));
  } finally {
    window.removeEventListener(APPEARANCE_CHANGE_EVENT, paint);
  }
});

it('rejects a second preview on the same window and invalidates stale cleanup even for the same colors', () => {
  const leave = vi.fn();
  const first = startThemePreview(document.documentElement, 'default', leave)!;
  expect(startThemePreview(document.documentElement, 'default', leave)).toBeNull();
  expect(first.show('unknown' as ThemePresetId)).toBe(false);
  expect(first.show('warm')).toBe(true);
  act(() => applyPreferencesToDocument({ ...DEFAULT_PREFERENCES, colorScheme: 'dark', themePreset: 'warm' }));
  expect(leave).toHaveBeenCalledOnce();
  const second = startThemePreview(document.documentElement, 'warm', leave)!;
  expect(second.show('graphite')).toBe(true);
  first.close();
  expect(first.show('default')).toBe(false);
  expect(data.themePreset).toBe('graphite');
  second.close();
  expect(data.themePreset).toBe('warm');
});

it('keeps Daylight light and invalidates a preview on a live system switch', () => {
  click(trigger);
  press('End');
  hover(1);
  vi.stubGlobal('matchMedia', () => ({ matches: true }));
  act(() => applyPreferencesToDocument({ ...DEFAULT_PREFERENCES, colorScheme: 'system' }));
  tick(220);
  expect(one(trigger)).toBeNull();
  expect(one(list)).toBeNull();
  expect(data.resolvedScheme).toBe('light');
  expect(data.themePreset).toBe('default');
  expect(startThemePreview(document.documentElement, 'default', vi.fn())).toBeNull();
  expect(apply).not.toHaveBeenCalled();
  vi.stubGlobal('matchMedia', () => ({ matches: false }));
  act(() => applyPreferencesToDocument({ ...DEFAULT_PREFERENCES, colorScheme: 'system' }));
  expect(one(trigger)).not.toBeNull();
  expect(one(list)).toBeNull();
});
