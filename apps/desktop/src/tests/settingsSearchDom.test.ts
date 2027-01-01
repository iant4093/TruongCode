// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { SETTINGS_TABS, type SettingsTabId } from '../lib/settings';
import { paletteSettings, searchSettings, settingsTarget } from '../lib/settingsSearch';
import { SettingsSearch } from '../components/SettingsSearch';
import { setFieldValue } from '../lib/fieldEdit';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('indexes each real settings page and groups partial keyword matches', () => {
  for (const { id, label } of SETTINGS_TABS) {
    expect(searchSettings(label).flat().some((hit) => hit.tab === id)).toBe(true);
    const results = paletteSettings(label);
    expect(results[0]).toEqual({ tab: id, label, group: label });
    expect(results.length).toBeLessThanOrEqual(5);
    expect(new Set(results.map((hit) => hit.tab + ':' + hit.label)).size).toBe(results.length);
  }
  expect(paletteSettings('settings font smoothing')[0]?.label).toBe('Text rendering');
  expect(paletteSettings('private-token-value')).toEqual([]);
  expect(searchSettings(' tErMInaL  cursor ').flat().map(({ label }) => label)).toEqual(['Cursor style', 'Cursor blink']);
  expect(searchSettings('test search')[0]?.[0]?.label).toBe('Test search');
  expect(searchSettings('sidebar')[0]?.[0]?.label).toBe('Sidebar');
  expect(searchSettings('return tomorrow')[0]?.[0]).toMatchObject({ tab: 'preferences', label: 'Snooze tabs' });
  for (const query of ['default external editor', 'open in VS Code', 'sublime text', 'cursor editor', 'zed ide']) {
    expect(searchSettings(query)[0]?.[0]).toMatchObject({ tab: 'preferences', label: 'Default external editor' });
  }
  expect(searchSettings('exa key')[0]?.[0]?.label).toBe('Web search');
  expect(searchSettings('model title')[0]?.[0]?.label).toBe('Title generation model');
  for (const query of ['startup updates', 'automatic check', 'check at launch', 'Check for updates at startup']) {
    expect(searchSettings(query)[0]?.[0]).toMatchObject({ tab: 'about', label: 'Updates' });
  }
  expect(searchSettings('---')).toEqual([]);
  expect(searchSettings('private-token-value')).toEqual([]);
});

it('finds visible titles that differ from short search labels and falls back when a control is unavailable', () => {
  const panel = document.createElement('div');
  panel.innerHTML = '<h3 class="settings-page-title">Preferences</h3>' +
    '<div class="settings-pref-row"><span class="settings-pref-title">Auto-resume when a background shell finishes</span></div>' +
    '<div class="settings-card-title">Current workspace</div>';
  expect(settingsTarget(panel, 'Background shells')).toBe(panel.querySelector('.settings-pref-row'));
  expect(settingsTarget(panel, 'Workspace')).toBe(panel.querySelector('.settings-card-title'));
  expect(settingsTarget(panel, 'Unavailable')).toBe(panel.querySelector('h3'));
});

function searchHarness(showLanguageServers = false) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const selected = vi.fn();
  const render = (enabled: boolean) => act(() => {
    root.render(createElement(SettingsSearch, {
      activeTab: 'about', onSelectTab: selected, showLanguageServers: enabled,
    }));
  });
  render(showLanguageServers);
  const field = host.querySelector('input')!;
  const key = (key: string, init: KeyboardEventInit = {}) => act(() => {
    field.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }));
  });
  const type = (text: string) => act(() => { field.focus(); setFieldValue(field, text, text.length); });
  const active = () => field.getAttribute('aria-activedescendant');
  const rows = () => Array.from(host.querySelectorAll<HTMLElement>('[role="option"]'));
  const current = () => host.querySelector('[aria-selected="true"]')?.textContent;
  const close = () => {
    act(() => root.unmount());
    host.remove();
  };
  return { field, key, type, active, rows, current, close, render, selected };
}

it('does not activate a replacement setting after a host capability disappears or comes back', () => {
  const search = searchHarness(true);
  try {
    search.type('server');
    search.key('ArrowDown');
    expect(search.current()).toBe('Language server navigation');
    const original = search.active();
    search.render(false);
    expect(search.rows()[1].textContent).toBe('MCP servers');
    expect(search.rows()[1].id).not.toBe(original);
    expect(search.active()).toBeNull();
    search.key('Enter');
    search.render(true);
    expect(search.active()).toBeNull();
    search.key('Enter');
    expect(search.selected).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(search.field);
    expect(search.field.value).toBe('server');
    search.key('ArrowDown');
    expect(search.current()).toBe('Server');
    search.key('Enter');
    expect(search.selected).toHaveBeenCalledExactlyOnceWith('server');
  } finally { search.close(); }
});

it('keeps the exact available option and its accessible ID when another settings group moves', () => {
  const search = searchHarness();
  try {
    search.type('server');
    search.key('ArrowDown');
    const id = search.active();
    expect(search.current()).toBe('MCP servers');
    search.render(true);
    expect(search.rows()[1].textContent).toBe('Language server navigation');
    expect(search.current()).toBe('MCP servers');
    expect(search.active()).toBe(id);
    for (const flags of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) search.key('Enter', flags);
    expect(search.selected).not.toHaveBeenCalled();
    search.key('Enter');
    expect(search.selected).toHaveBeenCalledExactlyOnceWith('mcp');
  } finally { search.close(); }
});

it('drops a hidden selection before Enter, on scroll and on resize, and recovers at the visible edge', () => {
  const search = searchHarness();
  let start = 0;
  const bounds = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.getAttribute('role') === 'listbox') return new DOMRect(0, 30, 200, 90);
    const index = search.rows().indexOf(this);
    return new DOMRect(0, 30 + (index - start) * 30, 195, 30);
  });
  try {
    search.type('a');
    const rows = search.rows();
    const pane = rows[0].closest('[role="listbox"]')!;
    expect(search.active()).toBe(rows[0].id);
    start = 4;
    search.key('Enter'); // Wheel geometry can change before the scroll event.
    expect(search.active()).toBeNull();
    expect(search.field.value).toBe('a');
    search.key('ArrowDown');
    expect(search.active()).toBe(rows[4].id);
    start = 9;
    act(() => { pane.dispatchEvent(new Event('scroll')); });
    expect(search.active()).toBeNull();
    search.key('ArrowUp');
    expect(search.active()).toBe(rows[11].id);
    start = 13;
    act(() => { window.dispatchEvent(new Event('resize')); });
    expect(search.active()).toBeNull();
    search.key('Enter');
    expect(search.selected).not.toHaveBeenCalled();
    act(() => rows[14].click());
    expect(search.selected).toHaveBeenCalledExactlyOnceWith(searchSettings('a').flat()[14].tab);
    expect(search.field.value).toBe('');
  } finally {
    bounds.mockRestore();
    search.close();
  }
});

it('preserves Settings search and focus when Escape returns from a menu until a fresh press', () => {
  const search = searchHarness();
  const { field } = search;
  try {
    search.type('terminal cursor');
    act(() => field.blur());
    expect(search.rows()).toHaveLength(0);
    act(() => { field.focus(); field.setSelectionRange(1, 4, 'backward'); });
    for (const flags of [{ repeat: true }, { shiftKey: true }, { altKey: true }, { ctrlKey: true }, { metaKey: true },
      { isComposing: true }, { keyCode: 229 }]) {
      search.key('Escape', flags);
      expect(document.activeElement).toBe(field);
      expect([field.value, field.selectionStart, field.selectionEnd, field.selectionDirection])
        .toEqual(['terminal cursor', 1, 4, 'backward']);
      expect(search.rows()).toHaveLength(2);
    }
    search.key('ArrowDown');
    expect(search.current()).toBe('Cursor blink');
    field.dispatchEvent(new KeyboardEvent('keyup', { key: 'Escape', bubbles: true }));
    search.key('Escape');
    expect(field.value).toBe('');
    expect(search.rows()).toHaveLength(0);
    search.key('Escape', { repeat: true });
    expect(document.activeElement).toBe(field);
    search.key('Escape');
    expect(document.activeElement).not.toBe(field);
    expect(search.selected).not.toHaveBeenCalled();
  } finally { search.close(); }
});

it('navigates results, reveals a control on another tab and dismisses without invoking a setting', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const selected = vi.fn();
  function render(tab: SettingsTabId) {
    act(() => root.render(createElement('div', null,
      createElement(SettingsSearch, { activeTab: tab, onSelectTab: selected }),
      createElement('div', { id: 'settings-panel-' + tab, tabIndex: -1 },
        createElement('div', { className: 'settings-pref-title' }, 'Cursor blink')))));
  }
  try {
    render('about');
    const input = host.querySelector('input')!;
    const key = (key: string) => act(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
    act(() => { input.focus(); setFieldValue(input, 'terminal cursor', 15); });
    expect(host.querySelectorAll('[role=option]')).toHaveLength(2);
    key('ArrowUp');
    expect(host.querySelector('[aria-selected=true]')?.textContent).toBe('Cursor blink');
    key('ArrowDown');
    expect(host.querySelector('[aria-selected=true]')?.textContent).toBe('Cursor style');
    key('Escape');
    expect(input.value).toBe('');
    expect(selected).not.toHaveBeenCalled();
    act(() => setFieldValue(input, 'no-match-zzz', 12));
    expect(host.querySelector('[role=status]')?.textContent).toContain('No matching');
    act(() => setFieldValue(input, 'blink', 5));
    key('Enter');
    expect(selected).toHaveBeenCalledWith('preferences');
    render('preferences');
    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    expect(host.querySelector('.settings-search-highlight')?.textContent).toBe('Cursor blink');
    expect(document.activeElement?.id).toBe('settings-panel-preferences');
    expect(host.querySelector('[role=listbox]')).toBeNull();
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

it('normalizes keyboard composition consistently across settings and the quick switcher', () => {
  for (const query of ['Ｓｉｄｅｂａｒ', 'SİDEBAR', 'SI\u0307DEBAR']) {
    expect(searchSettings(query).flat()[0]?.label).toBe('Sidebar');
    expect(paletteSettings('settings ' + query)[0]?.label).toBe('Sidebar');
  }
  for (const query of ['Sideba\u0301r', 'Sidebár', '\u0301']) {
    expect(searchSettings(query)).toEqual([]);
    expect(paletteSettings(query)).toEqual([]);
  }
});

it('finds Option as Meta by keyboard layout and accent terms only on a Mac', () => {
  const platform = vi.spyOn(navigator, 'platform', 'get');
  const agent = vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('WebView');
  try {
    platform.mockReturnValue('MacIntel');
    for (const query of ['Option as Meta', 'terminal accents', 'terminal keyboard layout']) {
      expect(searchSettings(query).flat()).toContainEqual({
        group: 'Preferences', tab: 'preferences', label: 'Option as Meta',
      });
      expect(searchSettings(query, false, 'side')).toEqual([]);
    }
    for (const other of ['Win32', 'Linux x86_64']) {
      platform.mockReturnValue(other);
      expect(searchSettings('Option as Meta')).toEqual([]);
    }
  } finally {
    agent.mockRestore();
    platform.mockRestore();
  }
});

it('advertises the Ctrl+V paste option only in Windows terminal settings', () => {
  const platform = vi.spyOn(navigator, 'platform', 'get');
  try {
    platform.mockReturnValue('Win32');
    expect(searchSettings('terminal quoted insert').flat()).toEqual([
      { group: 'Preferences', tab: 'preferences', label: 'Paste with Ctrl+V' },
    ]);
    expect(searchSettings('terminal quoted insert', false, 'side')).toEqual([]);
    platform.mockReturnValue('MacIntel');
    expect(searchSettings('terminal quoted insert')).toEqual([]);
  } finally {
    platform.mockRestore();
  }
});

it('reveals a loaded provider once for a switcher jump unless a newer interaction owns focus', async () => {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const selected = vi.fn();
  const frame = () => act(async () => new Promise<void>(resolve => requestAnimationFrame(() => resolve())));
  try {
    for (const action of ['reveal', 'focus', 'switch']) {
      const reveal = paletteSettings('settings OpenRouter')[0];
      const show = (loading: boolean, activeTab: SettingsTabId = 'providers') => act(() => root.render(createElement('div', null,
        createElement(SettingsSearch, { activeTab, onSelectTab: selected, reveal }),
        createElement('div', { id: 'settings-panel-providers', tabIndex: -1 },
          createElement('section', { 'aria-labelledby': 'settings-providers-title', 'aria-busy': loading || undefined },
            createElement('h3', { className: 'settings-page-title', id: 'settings-providers-title' }, 'Providers'),
            createElement('button', { id: 'other' }, 'Other action'),
            loading ? null : createElement('div', { 'data-bundled-provider': 'openrouter', tabIndex: -1 }, 'OpenRouter'))))));
      show(true);
      await frame();
      expect(host.querySelector('.settings-search-highlight')).toBeNull();
      const other = host.querySelector<HTMLButtonElement>('#other')!;
      if (action === 'focus') act(() => other.focus());
      if (action === 'switch') {
        act(() => {
          other.blur();
          document.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight' }));
        });
        show(true, 'models');
        show(true);
      }
      show(false);
      await frame();
      const row = host.querySelector('[data-bundled-provider]');
      expect(document.activeElement).toBe(action === 'reveal' ? row : action === 'focus' ? other : document.body);
      expect(host.querySelector('.settings-search-highlight')).toBe(action === 'reveal' ? row : null);
      expect(selected).not.toHaveBeenCalled();
    }
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
