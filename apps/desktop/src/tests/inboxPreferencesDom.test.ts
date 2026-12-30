// @vitest-environment jsdom
// T66 Preferences DOM: the Interface layout control gains the third Inbox
// option, its OpenCode copy, the always-on sidebar note and the unchanged
// Sidebar toggle only for Side tabs.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PreferencesPanel } from '../components/SettingsPages';
import { defaultPreferences, type UiPreferences } from '../lib/preferences';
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

function render(preferences: UiPreferences, locked = false) {
  const onChangePreferences = vi.fn();
  act(() => {
    root.render(
      createElement(PreferencesPanel, {
        phase: 'ready',
        board: initialState(),
        locked,
        preferences,
        onChangePreferences,
        onOpenWorkspace: vi.fn(),
        onOpenSetup: vi.fn(),
        canChangeSetup: true,
        sidebarShortcut: '⇧⌘B',
        autoResume: true,
        autoResumeReady: true,
        autoResumePending: false,
        autoResumeError: null,
        onSetAutoResume: vi.fn(),
      }),
    );
  });
  return onChangePreferences;
}

const layoutGroup = () =>
  container.querySelector<HTMLElement>('.segmented-control[aria-label="Interface layout"]')!;

describe('Preferences — Interface layout Inbox option (T66)', () => {
  it('explains the request-only switch, keeps the stored value, and edits just that field in unlocked Inbox', () => {
    const control = () => container.querySelector<HTMLButtonElement>(
      'button[role="switch"][aria-label="Only approvals and questions in Needs attention"]',
    )!;
    const prefs = { ...defaultPreferences(), interfaceLayout: 'inbox' as const };
    const onChange = render(prefs);
    expect(control().getAttribute('aria-checked')).toBe('false');
    expect(document.getElementById(control().getAttribute('aria-describedby')!)?.textContent)
      .toContain('Unread chats keep their dots');
    act(() => control().click());
    expect(onChange).toHaveBeenCalledExactlyOnceWith({ inboxNeedsAttentionOnly: true });
    const enabled = render({ ...prefs, inboxNeedsAttentionOnly: true });
    act(() => control().click());
    expect(enabled).toHaveBeenCalledExactlyOnceWith({ inboxNeedsAttentionOnly: false });
    for (const interfaceLayout of ['inbox', 'top', 'side'] as const) {
      const disabled = render({ ...prefs, interfaceLayout, inboxNeedsAttentionOnly: true }, interfaceLayout === 'inbox');
      expect(control().disabled).toBe(true);
      expect(control().getAttribute('aria-checked')).toBe('true');
      act(() => control().click());
      expect(disabled).not.toHaveBeenCalled();
    }
  });

  it('renders a three-option segmented control with Inbox last and OpenCode copy', () => {
    render(defaultPreferences());
    const group = layoutGroup();
    const buttons = Array.from(group.querySelectorAll<HTMLButtonElement>('button'));
    expect(buttons.map((button) => button.textContent)).toEqual(['Side tabs', 'Top tabs', 'Inbox']);
    expect(buttons.map((button) => button.getAttribute('aria-pressed'))).toEqual([
      'true',
      'false',
      'false',
    ]);
    expect(container.textContent).toContain(
      'Side tabs, top tabs, or Inbox — the sidebar sorts sessions by what needs you.',
    );
    // Side tabs keeps the existing Sidebar visibility toggle.
    expect(container.textContent).toContain('Toggle with ⇧⌘B.');
    expect(container.querySelector('[data-testid="inbox-layout-note"]')).toBeNull();
  });

  it('selects Inbox through the control and explains the always-on sidebar', () => {
    const onChangePreferences = render(defaultPreferences());
    const inboxButton = layoutGroup().querySelectorAll<HTMLButtonElement>('button')[2]!;
    act(() => inboxButton.click());
    expect(onChangePreferences).toHaveBeenCalledWith({ interfaceLayout: 'inbox' });

    act(() => root.unmount());
    root = createRoot(container);
    render({ ...defaultPreferences(), interfaceLayout: 'inbox', sidebarVisible: false });
    expect(layoutGroup().querySelectorAll('button')[2]?.getAttribute('aria-pressed')).toBe('true');
    // Inbox always shows the sidebar: no hide toggle, a quiet "Always on" note instead.
    expect(container.querySelector('[data-testid="inbox-layout-note"]')?.textContent).toContain(
      'Always on',
    );
    expect(container.textContent).toContain('Inbox always keeps the sidebar open.');
    expect(container.textContent).not.toContain('Toggle with ⇧⌘B.');
  });

  it('shows neither the Sidebar toggle nor the Inbox note for Top tabs', () => {
    render({ ...defaultPreferences(), interfaceLayout: 'top' });
    expect(layoutGroup().querySelectorAll('button')[1]?.getAttribute('aria-pressed')).toBe('true');
    expect(container.querySelector('[data-testid="inbox-layout-note"]')).toBeNull();
    expect(container.textContent).not.toContain('Toggle with ⇧⌘B.');
  });
});
