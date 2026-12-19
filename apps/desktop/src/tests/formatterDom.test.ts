// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { PreferencesPanel } from '../components/SettingsPages';
import { defaultPreferences } from '../lib/preferences';
import { initialState } from '../lib/workbench';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('gates format on edit on the saved setting, idle state, and project opt-outs', () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  const save = vi.fn();
  const render = (enabled?: boolean, busy = false, pending = false, locked = false) => {
    act(() => root.render(createElement(PreferencesPanel, {
      phase: 'ready', board: { ...initialState(), busy }, locked,
      preferences: defaultPreferences(), onChangePreferences: vi.fn(),
      onOpenWorkspace: vi.fn(), onOpenSetup: vi.fn(), canChangeSetup: true,
      autoResume: true, autoResumeReady: true, autoResumePending: false,
      autoResumeError: null, onSetAutoResume: vi.fn(),
      formatOnEdit: enabled, formatterCount: 0, formatPending: pending, onSetFormatOnEdit: save,
    })));
    return container.querySelector<HTMLButtonElement>('button[aria-label="Format on edit"]')!;
  };
  try {
    expect(render().disabled).toBe(true);
    expect(render(false, true).disabled).toBe(true);
    expect(render(false, false, true).disabled).toBe(true);
    expect(render(false, false, false, true).disabled).toBe(true);
    const toggle = render(false);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    act(() => toggle.click());
    expect(save).toHaveBeenCalledWith(true);
    expect(render(true).getAttribute('aria-checked')).toBe('true');
    expect(container.textContent).toContain('No formatting rules are active in this project');
  } finally {
    act(() => root.unmount());
  }
});

it('shows billing and project veto before changing the classification opt-in', () => {
  const container = document.createElement('div');
  const root = createRoot(container);
  const save = vi.fn();
  const render = (enabled?: boolean, busy = false, pending = false, locked = false) => {
    act(() => root.render(createElement(PreferencesPanel, {
      phase: 'ready', board: { ...initialState(), busy }, locked,
      preferences: defaultPreferences(), onChangePreferences: vi.fn(),
      onOpenWorkspace: vi.fn(), onOpenSetup: vi.fn(), canChangeSetup: true,
      autoResume: true, autoResumeReady: true, autoResumePending: false,
      autoResumeError: null, onSetAutoResume: vi.fn(),
      openaiDecisions: enabled, decisionsBlocked: true, decisionsPending: pending,
      onSetOpenaiDecisions: save,
    })));
    return container.querySelector<HTMLButtonElement>('button[aria-label="OpenAI classifications"]')!;
  };
  try {
    expect(render().disabled).toBe(true);
    expect(render(false, true).disabled).toBe(true);
    expect(render(false, false, true).disabled).toBe(true);
    expect(render(false, false, false, true).disabled).toBe(true);
    const toggle = render(false);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    expect(container.textContent).toContain('separately billed');
    expect(container.textContent).toContain('Accept all');
    expect(container.textContent).not.toContain('This project has disabled classifications');
    expect(save).not.toHaveBeenCalled();
    act(() => toggle.click());
    expect(save).toHaveBeenCalledWith(true);
    expect(render(true).getAttribute('aria-checked')).toBe('true');
    expect(container.textContent).toContain('This project has disabled classifications');
  } finally {
    act(() => root.unmount());
  }
});
