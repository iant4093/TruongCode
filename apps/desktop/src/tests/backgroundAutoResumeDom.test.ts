// @vitest-environment jsdom
// T90 Preferences DOM: the "Auto-resume when a background shell finishes"
// toggle lives under Background shells, reflects the saved preference, is
// disabled until the overview loads / while a save is in flight, calls
// `onSetAutoResume` with the inverse value and shows the inline save error.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PreferencesPanel } from '../components/SettingsPages';
import { defaultPreferences } from '../lib/preferences';
import { initialState } from '../lib/workbench';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
});

function render({
  autoResume = true,
  autoResumeReady = true,
  autoResumePending = false,
  autoResumeError = null as string | null,
  locked = false,
  onSetAutoResume = vi.fn(),
} = {}) {
  act(() => {
    root.render(
      createElement(PreferencesPanel, {
        phase: 'ready',
        board: initialState(),
        locked,
        preferences: defaultPreferences(),
        onChangePreferences: vi.fn(),
        onOpenWorkspace: vi.fn(),
        onOpenSetup: vi.fn(),
        canChangeSetup: true,
        sidebarShortcut: '⇧⌘B',
        autoResume,
        autoResumeReady,
        autoResumePending,
        autoResumeError,
        onSetAutoResume,
      }),
    );
  });
  return onSetAutoResume;
}

const toggle = () =>
  container.querySelector<HTMLButtonElement>(
    'button[role="switch"][aria-label="Auto-resume when a background shell finishes"]',
  );

describe('Preferences — background auto-resume toggle (T90)', () => {
  it('renders under Background shells with the saved value and toggles both ways', () => {
    const onSet = render({ autoResume: true });
    const control = toggle();
    expect(control).not.toBeNull();
    expect(control?.getAttribute('aria-checked')).toBe('true');
    expect(control?.disabled).toBe(false);
    expect(container.textContent).toContain('Background shells');
    expect(container.textContent).toContain('Auto-resume when a background shell finishes');
    expect(container.textContent).toContain('share one resume turn, oldest first');
    expect(container.textContent).toContain('Inline bash_wait/bash_kill results never trigger a resume');
    expect(container.textContent).toContain('CLI runs never auto-resume');

    act(() => control?.click());
    expect(onSet).toHaveBeenCalledTimes(1);
    expect(onSet).toHaveBeenCalledWith(false);

    const onEnable = render({ autoResume: false });
    const off = toggle();
    expect(off?.getAttribute('aria-checked')).toBe('false');
    act(() => off?.click());
    expect(onEnable).toHaveBeenCalledWith(true);
  });

  it('is disabled until the overview is ready, while saving, and while the settings are locked', () => {
    render({ autoResumeReady: false });
    expect(toggle()?.disabled).toBe(true);

    render({ autoResumeReady: true, autoResumePending: true });
    expect(toggle()?.disabled).toBe(true);

    render({ autoResumeReady: true, locked: true });
    expect(toggle()?.disabled).toBe(true);

    const onSet = render({ autoResumeReady: true, autoResumePending: false, locked: false });
    expect(toggle()?.disabled).toBe(false);
    act(() => toggle()?.click());
    expect(onSet).toHaveBeenCalledWith(false);
  });

  it('shows the inline save error in an alert banner', () => {
    render({ autoResumeError: 'Could not save the auto-resume preference' });
    const alert = container.querySelector('.error-banner[role="alert"]');
    expect(alert).not.toBeNull();
    expect(alert?.textContent).toContain('Could not save the auto-resume preference');
    expect(toggle()).not.toBeNull();
  });
});
