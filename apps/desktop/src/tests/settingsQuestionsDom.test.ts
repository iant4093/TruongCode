// @vitest-environment jsdom
// T69 DOM tests: Settings → Notifications gains Questions desktop + sound
// toggles (OpenCode category order Agent / Permissions / Questions / Errors),
// and Settings → Preferences gains "Submit question answers with" (Enter /
// ⌘Enter, or Ctrl+Enter off macOS) backed by the persisted questionSubmitKey.
import { act, createElement, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NotificationsPanel, PreferencesPanel } from '../components/SettingsPages';
import { DEFAULT_PREFERENCES, type UiPreferences } from '../lib/preferences';
import { paletteSettings } from '../lib/settingsSearch';
import { initialState as initialWorkbench, type WorkbenchState } from '../lib/workbench';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MAC_UA =
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36';
const WIN_UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36';

const BOARD: WorkbenchState = initialWorkbench();

function rowByTitle(container: HTMLElement, title: string): HTMLElement {
  const row = Array.from(container.querySelectorAll<HTMLElement>('.settings-pref-row')).find(
    (candidate) => candidate.querySelector('.settings-pref-title')?.textContent === title,
  );
  if (!row) throw new Error(`settings row not found: ${title}`);
  return row;
}

function rowTitles(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll('.settings-pref-title')).map(
    (node) => node.textContent ?? '',
  );
}

function switchButton(row: HTMLElement): HTMLButtonElement {
  const button = row.querySelector<HTMLButtonElement>('button[role="switch"]');
  if (!button) throw new Error('switch not found');
  return button;
}

function click(element: HTMLElement): void {
  act(() => {
    element.click();
  });
}

function PreferencesHarness({
  initial,
  onChange,
}: {
  initial?: Partial<UiPreferences>;
  onChange: (patch: Partial<UiPreferences>) => void;
}) {
  const [prefs, setPrefs] = useState<UiPreferences>({ ...DEFAULT_PREFERENCES, ...initial });
  return createElement(PreferencesPanel, {
    phase: 'ready',
    board: BOARD,
    locked: false,
    preferences: prefs,
    onChangePreferences: (patch: Partial<UiPreferences>) => {
      onChange(patch);
      setPrefs((previous) => ({ ...previous, ...patch }));
    },
    onOpenWorkspace: () => undefined,
    onOpenSetup: () => undefined,
    canChangeSetup: true,
    sidebarShortcut: '⇧⌘B',
    autoResume: true,
    autoResumeReady: true,
    autoResumePending: false,
    autoResumeError: null,
    onSetAutoResume: () => undefined,
  });
}

function NotificationsHarness({
  initial,
  onChange,
}: {
  initial?: Partial<UiPreferences>;
  onChange: (patch: Partial<UiPreferences>) => void;
}) {
  const [prefs, setPrefs] = useState<UiPreferences>({ ...DEFAULT_PREFERENCES, ...initial });
  return createElement(NotificationsPanel, {
    preferences: prefs,
    onChangePreferences: (patch: Partial<UiPreferences>) => {
      onChange(patch);
      setPrefs((previous) => ({ ...previous, ...patch }));
    },
    permission: 'unknown',
    onRequestPermission: () => undefined,
  });
}

describe('Settings → Notifications — T69 Questions rows (T99 per-event select)', () => {
  let container: HTMLDivElement;
  let root: Root;
  let changes: Array<Partial<UiPreferences>>;

  beforeEach(() => {
    vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(MAC_UA);
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    changes = [];
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    vi.restoreAllMocks();
  });

  function render(initial?: Partial<UiPreferences>) {
    act(() => {
      root.render(
        createElement(NotificationsHarness, {
          initial,
          onChange: (patch: Partial<UiPreferences>) => changes.push(patch),
        }),
      );
    });
  }

  function soundSelect(label: string): HTMLSelectElement {
    const element = container.querySelector<HTMLSelectElement>(
      `[aria-label="Sound for ${label}"]`,
    );
    if (!element) throw new Error(`sound select not found: ${label}`);
    return element;
  }

  function chooseSound(label: string, value: string): void {
    act(() => {
      const element = soundSelect(label);
      element.value = value;
      element.dispatchEvent(new Event('change', { bubbles: true }));
    });
  }

  it('places Questions between Permissions and Errors for desktop notifications and per-event sound choices', () => {
    render();
    const desktop = container.querySelector('[aria-label="Desktop notifications"]');
    const sound = container.querySelector('[aria-label="Sound effects"]');
    if (!desktop || !sound) throw new Error('notification groups not found');
    expect(rowTitles(desktop as HTMLElement)).toEqual([
      'Agent',
      'Permissions',
      'Questions',
      'Errors',
    ]);
    expect(rowTitles(sound as HTMLElement)).toEqual([
      'Agent',
      'Permissions',
      'Questions',
      'Errors',
      'Interface',
    ]);
    expect(
      desktop.querySelector('.settings-pref-desc')?.textContent,
    ).toBe('When the agent finishes or needs attention.');
    // T69 copy: concise and distinct from Permissions.
    expect(rowByTitle(desktop as HTMLElement, 'Questions').querySelector('.settings-pref-desc')?.textContent).toBe(
      'When the agent asks a question.',
    );
    expect(rowByTitle(sound as HTMLElement, 'Questions').querySelector('.settings-pref-desc')?.textContent).toBe(
      'Chime when the agent asks a question.',
    );
    // T99: the four event rows are selects; Interface stays the only switch.
    expect(soundSelect('Questions').value).toBe('pack');
    expect(soundSelect('Questions').getAttribute('aria-label')).toBe('Sound for Questions');
    expect((sound as HTMLElement).querySelectorAll('button[role="switch"]')).toHaveLength(1);
    expect(switchButton(sound as HTMLElement).getAttribute('aria-label')).toBe(
      'Sound effect: Interface',
    );
    expect((sound as HTMLElement).querySelector('button[aria-label="Sound effect: Questions"]')).toBeNull();
    // No duplicate Questions controls.
    expect((sound as HTMLElement).querySelectorAll('[aria-label="Sound for Questions"]')).toHaveLength(1);
  });

  it('defaults desktop Questions on and the Questions sound to Use sound pack; both persist independently', () => {
    render();
    const desktop = container.querySelector('[aria-label="Desktop notifications"]') as HTMLElement;
    const sound = container.querySelector('[aria-label="Sound effects"]') as HTMLElement;
    const desktopSwitch = switchButton(rowByTitle(desktop, 'Questions'));
    const questionsSelect = soundSelect('Questions');
    expect(desktopSwitch.getAttribute('aria-label')).toBe('Desktop notification: Questions');
    expect(desktopSwitch.getAttribute('aria-checked')).toBe('true');
    expect(questionsSelect.getAttribute('aria-label')).toBe('Sound for Questions');
    expect(questionsSelect.value).toBe('pack');
    expect(Array.from(questionsSelect.options).map((option) => [option.value, option.textContent])).toEqual([
      ['pack', 'Use sound pack — Default'],
      ['default', 'Default'],
      ['soft', 'Soft'],
      ['crisp', 'Crisp'],
      ['none', 'None'],
    ]);

    click(desktopSwitch);
    expect(changes).toContainEqual({ notifyQuestions: false });
    expect(switchButton(rowByTitle(desktop, 'Questions')).getAttribute('aria-checked')).toBe('false');
    // The sound choice and the other categories were not touched.
    expect(soundSelect('Questions').value).toBe('pack');
    expect(changes).toHaveLength(1);

    click(switchButton(rowByTitle(desktop, 'Questions')));
    expect(changes).toContainEqual({ notifyQuestions: true });
    // T99: sound is a per-event select (no on/off switch); choosing None persists.
    chooseSound('Questions', 'none');
    expect(changes).toContainEqual({
      soundByEvent: { agent: 'pack', permissions: 'pack', questions: 'none', errors: 'pack' },
    });
    expect(soundSelect('Questions').value).toBe('none');
    chooseSound('Questions', 'crisp');
    expect(changes).toContainEqual({
      soundByEvent: { agent: 'pack', permissions: 'pack', questions: 'crisp', errors: 'pack' },
    });
    expect(soundSelect('Questions').value).toBe('crisp');
    expect((sound as HTMLElement).querySelectorAll('button[role="switch"]')).toHaveLength(1);
  });

  it('keeps an explicitly stored off state (desktop switch off, Questions choice None)', () => {
    render({
      notifyQuestions: false,
      soundByEvent: { agent: 'pack', permissions: 'pack', questions: 'none', errors: 'pack' },
    });
    const desktop = container.querySelector('[aria-label="Desktop notifications"]') as HTMLElement;
    const sound = container.querySelector('[aria-label="Sound effects"]') as HTMLElement;
    expect(switchButton(rowByTitle(desktop, 'Questions')).getAttribute('aria-checked')).toBe('false');
    expect(soundSelect('Questions').value).toBe('none');
    // The Interface toggle is untouched and still off by default.
    expect(switchButton(sound).getAttribute('aria-checked')).toBe('false');
    expect(changes).toEqual([]);
  });
});

describe('Settings → Preferences — T69 question submit key', () => {
  let container: HTMLDivElement;
  let root: Root;
  let changes: Array<Partial<UiPreferences>>;

  beforeEach(() => {
    vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(MAC_UA);
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    changes = [];
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    vi.restoreAllMocks();
  });

  function render(initial?: Partial<UiPreferences>) {
    act(() => {
      root.render(
        createElement(PreferencesHarness, {
          initial,
          onChange: (patch: Partial<UiPreferences>) => changes.push(patch),
        }),
      );
    });
  }

  it('offers a searchable, local web sources toggle under Preferences', () => {
    render();
    expect(paletteSettings('sources')[0]).toMatchObject({ tab: 'preferences', label: 'Sources' });
    const toggle = switchButton(rowByTitle(container, 'Sources'));
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    click(toggle);
    expect(toggle.getAttribute('aria-checked')).toBe('true');
    click(toggle);
    expect(changes).toEqual([{ showSources: true }, { showSources: false }]);
  });

  it('toggles empty Enter review independently from the regular follow-up preference', () => {
    render({ followUpBehavior: 'queue' });
    const row = rowByTitle(container, 'Review queued prompt with Enter');
    expect(row.textContent).toContain('Sending requires confirmation');
    const toggle = switchButton(row);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    click(toggle);
    expect(toggle.getAttribute('aria-checked')).toBe('true');
    click(toggle);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    expect(changes).toEqual([{ reviewQueuedOnEnter: true }, { reviewQueuedOnEnter: false }]);
  });

  it('renders the row after Follow-up behavior with Enter selected and ⌘Enter / Ctrl+Enter options', () => {
    render();
    const group = container.querySelector(
      '[aria-label="Composer and permission preferences"]',
    ) as HTMLElement;
    if (!group) throw new Error('preferences group not found');
    expect(rowTitles(group)).toEqual([
      'Follow-up behavior',
      'Review queued prompt with Enter',
      'Submit question answers with',
      'Spellcheck',
      'Format on edit',
      'OpenAI classifications',
      'Chat handoffs',
      'Local artifacts',
      'Auto-accept permissions by default',
    ]);
    const row = rowByTitle(group, 'Submit question answers with');
    expect(row.querySelector('.settings-pref-desc')?.textContent).toBe(
      'Enter submits. Shift+Enter adds a newline.',
    );
    const segmented = row.querySelector('[role="group"][aria-label="Submit question answers with"]');
    if (!segmented) throw new Error('segmented control not found');
    const buttons = Array.from(segmented.querySelectorAll<HTMLButtonElement>('button'));
    expect(buttons.map((button) => button.textContent)).toEqual(['Enter', '⌘Enter']);
    expect(buttons.map((button) => button.getAttribute('aria-pressed'))).toEqual(['true', 'false']);
  });

  it('switches to ⌘Enter, updates the hint, persists the choice and switches back', () => {
    render();
    const row = () => rowByTitle(container, 'Submit question answers with');
    const button = (label: string): HTMLButtonElement => {
      const match = Array.from(row().querySelectorAll<HTMLButtonElement>('button')).find(
        (candidate) => candidate.textContent === label,
      );
      if (!match) throw new Error(`submit-key option not found: ${label}`);
      return match;
    };
    click(button('⌘Enter'));
    expect(changes).toContainEqual({ questionSubmitKey: 'modEnter' });
    expect(button('Enter').getAttribute('aria-pressed')).toBe('false');
    expect(button('⌘Enter').getAttribute('aria-pressed')).toBe('true');
    expect(row().querySelector('.settings-pref-desc')?.textContent).toBe(
      '⌘Enter submits. Enter selects a choice or adds a newline.',
    );
    // Round-trip: the segmented control reflects the persisted preference.
    act(() => root.unmount());
    root = createRoot(container);
    render({ questionSubmitKey: 'modEnter' });
    expect(
      Array.from(container.querySelectorAll<HTMLButtonElement>('[aria-label="Submit question answers with"] button')).map(
        (entry) => entry.getAttribute('aria-pressed'),
      ),
    ).toEqual(['false', 'true']);
    click(
      Array.from(container.querySelectorAll<HTMLButtonElement>('[aria-label="Submit question answers with"] button')).find(
        (entry) => entry.textContent === 'Enter',
      ) as HTMLButtonElement,
    );
    expect(changes).toContainEqual({ questionSubmitKey: 'enter' });
    expect(row().querySelector('.settings-pref-desc')?.textContent).toBe(
      'Enter submits. Shift+Enter adds a newline.',
    );
  });

  it('labels the second option Ctrl+Enter off macOS', () => {
    vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(WIN_UA);
    render();
    const group = container.querySelector(
      '[aria-label="Composer and permission preferences"]',
    ) as HTMLElement;
    const row = rowByTitle(group, 'Submit question answers with');
    const labels = Array.from(row.querySelectorAll('button')).map((button) => button.textContent);
    expect(labels).toEqual(['Enter', 'Ctrl+Enter']);
    expect(row.querySelector('.settings-pref-desc')?.textContent).toBe(
      'Enter submits. Shift+Enter adds a newline.',
    );
  });
});
