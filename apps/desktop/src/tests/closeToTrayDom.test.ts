// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { PreferencesPanel } from '../components/SettingsPages';
import { defaultPreferences } from '../lib/preferences';
import { paletteSettings } from '../lib/settingsSearch';
import { initialState } from '../lib/workbench';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
afterEach(() => { vi.unstubAllGlobals(); });

it('makes Close to tray discoverable only in the Windows app and keeps it off by default', () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  const save = vi.fn();
  const render = (locked = false, closeToTray = false) => {
    act(() => root.render(createElement(PreferencesPanel, {
      phase: 'ready', board: initialState(), locked,
      preferences: { ...defaultPreferences(), closeToTray }, onChangePreferences: save,
      onOpenWorkspace: vi.fn(), onOpenSetup: vi.fn(), canChangeSetup: true,
      autoResume: true, autoResumeReady: true, autoResumePending: false,
      autoResumeError: null, onSetAutoResume: vi.fn(),
    })));
    return container.querySelector<HTMLButtonElement>('[role="switch"][aria-label="Close to tray"]');
  };
  try {
    vi.stubGlobal('navigator', { platform: 'Win32', userAgent: 'Windows NT' });
    expect(render()).toBeNull();
    expect(paletteSettings('close to tray')).toEqual([]);
    vi.stubGlobal('__TAURI_INTERNALS__', {});
    expect(render(true)?.disabled).toBe(true);
    const button = render();
    expect(button?.getAttribute('aria-checked')).toBe('false');
    expect(paletteSettings('windows minimize')[0]?.label).toBe('Close to tray');
    expect(container.textContent).toContain('running chats and terminals');
    act(() => button?.click());
    expect(save).toHaveBeenCalledWith({ closeToTray: true });
    expect(render(false, true)?.getAttribute('aria-checked')).toBe('true');
    vi.stubGlobal('navigator', { platform: 'MacIntel', userAgent: 'Macintosh' });
    expect(render(false, true)).toBeNull();
    expect(paletteSettings('close to tray')).toEqual([]);
  } finally {
    act(() => root.unmount());
  }
});
