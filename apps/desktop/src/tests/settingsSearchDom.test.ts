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
