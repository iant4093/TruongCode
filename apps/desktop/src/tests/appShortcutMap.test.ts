// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import { effectiveKeymap } from '../lib/keymap';
import { defaultPreferences, savePreferences } from '../lib/preferences';
import { snapshot, userMessage } from './fixtures';

type Settings = ComponentProps<typeof import('../components/SettingsView').SettingsView>;
const host = vi.hoisted(() => ({ invoke: vi.fn(), settings: null as Settings | null }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }));
vi.mock('../lib/keymap', async (original) => {
  const actual = await original<typeof import('../lib/keymap')>();
  return { ...actual, effectiveKeymap: vi.fn(actual.effectiveKeymap) };
});
vi.mock('../components/SettingsView', () => ({
  SettingsView(props: Settings) {
    host.settings = props;
    return createElement('div', { 'data-settings': props.activeTab });
  },
}));

it('reuses global bindings between edits and applies a Settings rebind even before the next paint', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  const scroll = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = vi.fn();
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const key = (key: string, code: string, init: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, code, bubbles: true, cancelable: true, ...init });
    (document.activeElement ?? window).dispatchEvent(event);
    return event.defaultPrevented;
  };
  host.invoke.mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return snapshot();
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'prune_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected request ' + name);
    }
  });
  localStorage.clear();
  const trigger = () => key('F8', 'F8', { ctrlKey: true, shiftKey: true });
  try {
    expect(savePreferences(defaultPreferences())).toBe(true);
    await act(async () => root.render(createElement(App)));
    const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
    act(() => input.focus());
    const compile = vi.mocked(effectiveKeymap);
    compile.mockClear();
    act(() => {
      for (let i = 0; i < 64; i++) key('e', 'KeyE');
      key('k', 'KeyK', { ctrlKey: true, isComposing: true });
      key('k', 'KeyK', { ctrlKey: true, keyCode: 229 });
    });
    expect(compile).not.toHaveBeenCalled();
    expect(container.querySelector('.palette-panel')).toBeNull();
    await act(async () => { key(',', 'Comma', { ctrlKey: true }); });
    await act(async () => { await vi.dynamicImportSettled(); });
    await act(async () => host.settings!.onSelectTab('shortcuts'));
    expect(host.settings?.activeTab).toBe('shortcuts');
    await act(async () => {
      const settings = host.settings!;
      expect(settings.onSaveShortcuts({ keymapOverrides: { commandPalette: ['Mod+Shift+F8'] } },
        settings.preferences.keymapOverrides)).toBeUndefined();
      settings.onBack();
      expect(trigger()).toBe(true);
    });
    expect(container.querySelector('.palette-panel')).not.toBeNull();
    await act(async () => { key('Escape', 'Escape'); });
    compile.mockClear();
    await act(async () => { key('k', 'KeyK', { ctrlKey: true }); });
    expect(container.querySelector('.palette-panel')).toBeNull();
    await act(async () => { expect(trigger()).toBe(true); });
    expect(container.querySelector('.palette-panel')).not.toBeNull();
    expect(compile).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    container.remove();
    Element.prototype.scrollIntoView = scroll;
    localStorage.clear();
    vi.unstubAllGlobals();
  }
});

it('leaves AltGr, composition, inline edits and modal focus alone before opening Jump to message', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  const scroll = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = vi.fn();
  const holder = document.createElement('div');
  const editor = document.createElement('div');
  editor.setAttribute('role', 'textbox');
  editor.tabIndex = 0;
  document.body.append(holder, editor);
  const root = createRoot(holder);
  host.invoke.mockImplementation(async (name: string) => {
    switch (name) {
      case 'bootstrap': return snapshot({ messages: [userMessage('request', 'Review this change')] });
      case 'get_home_overview': return { workspace_path: '/work/demo', projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_projects': case 'list_empty_sessions': case 'prune_empty_sessions':
      case 'pending_questions': case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected request ' + name);
    }
  });
  const jump = (init: KeyboardEventInit = {}, altGraph = false) => {
    const event = new KeyboardEvent('keydown', {
      bubbles: true, cancelable: true, key: 'g', code: 'KeyG', ctrlKey: true, altKey: true, ...init,
    });
    if (altGraph) Object.defineProperty(event, 'getModifierState', { value: (key: string) => key === 'AltGraph' });
    act(() => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  localStorage.clear();
  try {
    await act(async () => root.render(createElement(App)));
    const input = holder.querySelector<HTMLTextAreaElement>('.composer-input')!;
    const button = holder.querySelector<HTMLButtonElement>('[data-dock-toggle]')!;
    act(() => input.focus());
    expect(jump()).toBe(false);
    act(() => editor.focus());
    expect(jump()).toBe(false);
    act(() => button.focus());
    expect(jump({ key: 'ğ' })).toBe(false);
    expect(jump({}, true)).toBe(false);
    expect(jump({ isComposing: true })).toBe(false);
    expect(jump({ keyCode: 229 })).toBe(false);
    expect(jump({ repeat: true })).toBe(true);
    editor.setAttribute('aria-modal', 'true');
    expect(jump()).toBe(false);
    editor.removeAttribute('aria-modal');
    expect(holder.querySelector('.message-nav')).toBeNull();
    expect(jump()).toBe(true);
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(holder.querySelector('.message-nav')?.textContent).toContain('Review this change');
  } finally {
    act(() => root.unmount());
    holder.remove();
    editor.remove();
    Element.prototype.scrollIntoView = scroll;
    localStorage.clear();
    vi.unstubAllGlobals();
  }
});
