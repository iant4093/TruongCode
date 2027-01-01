// @vitest-environment jsdom
// T39 DOM-level tests: Settings → Shortcuts is a real editable keymap editor.
// Records replacements/additions, cancels on Esc, unbinds (button + Backspace),
// resets per action + all, refuses conflicts/reserved/modifier-less chords with
// inline + toast errors, shows Fixed rows without edit controls, and captures
// keys before the shell (bubble) handler can see them. The panel is rendered
// with a tiny stateful harness that mirrors App's `onChangePreferences`.
import { act, createElement, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ShortcutsPanel } from '../components/SettingsPanels';
import { SHORTCUT_SEARCH_TIMEOUT } from '../components/ShortcutsFilter';
import { setFieldValue } from '../lib/fieldEdit';
import { DEFAULT_PREFERENCES, type UiPreferences } from '../lib/preferences';
import { applyKeymapChord, type KeymapOverrides } from '../lib/keymap';
import { subscribeToasts, type ToastKind } from '../lib/toastBus';
import { paletteSettings, settingsTarget } from '../lib/settingsSearch';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MAC_UA =
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36';

interface HarnessProps {
  initial?: KeymapOverrides;
  onChange: (patch: Partial<UiPreferences>) => void;
}

function Harness({ initial, onChange }: HarnessProps) {
  const [prefs, setPrefs] = useState<UiPreferences>({
    ...DEFAULT_PREFERENCES,
    keymapOverrides: initial ?? {},
  });
  return createElement(ShortcutsPanel, {
    preferences: prefs,
    onChangePreferences: (patch: Partial<UiPreferences>) => {
      onChange(patch);
      setPrefs((prev) => ({ ...prev, ...patch }));
    },
  });
}

describe('ShortcutsPanel — editable keymap editor (T39)', () => {
  let container: HTMLDivElement;
  let root: Root;
  let changes: Array<Partial<UiPreferences>>;
  let toasts: Array<{ kind: ToastKind; text: string }>;
  let unsubscribe: () => void;

  beforeEach(() => {
    // Render as macOS so glyph keycaps and the mac default pairs are deterministic.
    vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue(MAC_UA);
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    changes = [];
    toasts = [];
    unsubscribe = subscribeToasts((kind, text) => {
      toasts.push({ kind, text });
    });
  });

  afterEach(() => {
    unsubscribe();
    act(() => root.unmount());
    container.remove();
    vi.restoreAllMocks();
  });

  function renderPanel(initial: KeymapOverrides = {}) {
    act(() => {
      root.render(
        createElement(Harness, {
          initial,
          onChange: (patch: Partial<UiPreferences>) => changes.push(patch),
        }),
      );
    });
  }

  function row(actionId: string): HTMLElement {
    const element = container.querySelector<HTMLElement>(`[data-shortcut-row="${actionId}"]`);
    if (element === null) throw new Error(`Missing shortcut row ${actionId}`);
    return element;
  }

  function button(selector: string): HTMLButtonElement {
    const element = container.querySelector<HTMLButtonElement>(selector);
    if (element === null) throw new Error(`Missing button ${selector}`);
    return element;
  }

  function click(element: HTMLElement | null): void {
    if (element === null) throw new Error('Cannot click a missing element');
    act(() => {
      element.click();
    });
  }

  function press(init: KeyboardEventInit & { key: string }): KeyboardEvent {
    const event = new KeyboardEvent('keydown', {
      bubbles: true,
      cancelable: true,
      ...init,
    });
    act(() => {
      window.dispatchEvent(event);
    });
    return event;
  }

  it('previews the OpenCode Enter layout and restores just those keys in one save per change', () => {
    renderPanel({ toggleSidebar: [] });
    const start = () => click(button('[data-enter-layout="OpenCode"]'));
    start();
    const review = container.querySelector('[aria-label="OpenCode Enter shortcuts"]')!;
    expect(review.textContent).toContain('Queue first');
    expect(review.textContent).toContain('Send in place');
    expect(review.textContent).toContain('Insert newline');
    expect(changes).toEqual([]);
    click(button('[data-enter-cancel]'));
    expect(changes).toEqual([]);
    start();
    click(button('[data-enter-apply]'));
    expect(changes).toHaveLength(1);
    expect(lastOverrides()).toMatchObject({
      toggleSidebar: [], composerQueueFirst: ['Alt+Enter'], composerInPlace: ['Ctrl+Enter'],
      composerNewline: ['Shift+Enter', 'Alt+Shift+Enter'],
    });
    expect(container.querySelector('[data-enter-apply]')).toBeNull();
    click(button('[data-enter-layout="TruongCode"]'));
    click(button('[data-enter-apply]'));
    expect(changes).toHaveLength(2);
    expect(lastOverrides()).toEqual({ toggleSidebar: [] });
  });

  it('keeps an open Enter review from replacing a newer shortcut change', () => {
    renderPanel();
    click(button('[data-enter-layout="OpenCode"]'));
    click(button('[data-shortcut-unbind="toggleSidebar"]'));
    expect(changes).toHaveLength(1);
    click(button('[data-enter-apply]'));
    expect(changes).toHaveLength(1);
    expect(container.querySelector('.composer-shortcuts [role="alert"]')?.textContent).toContain('Shortcuts changed');
    expect(lastOverrides()).toEqual({ toggleSidebar: [] });
  });

  function lastOverrides(): KeymapOverrides | null {
    const patch = changes[changes.length - 1];
    if (patch === undefined || patch.keymapOverrides === undefined) return null;
    return patch.keymapOverrides;
  }

  it('renders six groups, 74 editable rows and 12 fixed rows with no edit controls on fixed rows', () => {
    renderPanel();
    expect(Array.from(container.querySelectorAll('.shortcut-group-title')).map((el) => el.textContent?.trim())).toEqual([
      'General',
      'Tabs',
      'Sessions',
      'Composer',
      'Models',
      'Terminal',
    ]);
    const editable = container.querySelectorAll('.shortcut-edit-row');
    const fixed = container.querySelectorAll('.shortcut-fixed-row');
    expect(editable).toHaveLength(74);
    for (const [action, title] of [
      ['panelChatOnly', 'Chat only'], ['panelSplit', 'Split panel'], ['panelFull', 'Full panel'],
      ['panelOverlay', 'Show or hide chat in Full panel'],
    ] as const) {
      expect(row(action).textContent).toContain(title);
      expect(row(action).textContent).toContain('Not bound');
      expect(row(action).querySelector(`[data-shortcut-edit="${action}"]`)).not.toBeNull();
    }
    expect(row('toggleDock').textContent).toContain('Toggle workspace dock');
    expect(row('toggleDock').textContent).toContain('Not bound');
    expect(row('expandReview').textContent).toContain('Expand or restore Review');
    expect(row('expandReview').textContent).toContain('Not bound');
    expect(row('expandReview').querySelector('[data-shortcut-edit="expandReview"]')).not.toBeNull();
    expect(row('toggleDock').querySelector('[data-shortcut-edit="toggleDock"]')).not.toBeNull();
    expect(row('cycleDraftWorkspace').textContent).toContain('⌥⌘L');
    expect(row('openSettingsWindow').textContent).toContain('⇧⌘,');
    expect(row('attachReference').textContent).toContain('Attach from reference');
    expect(row('attachReference').textContent).toContain('Not bound');
    expect(row('attachReference').querySelector('[data-shortcut-edit="attachReference"]')).not.toBeNull();
    expect(fixed).toHaveLength(12);
    const voice = Array.from(fixed).find(el => el.textContent?.includes('Dictate into draft'));
    expect(voice?.textContent).toContain('⇧⌘M');
    expect(voice?.querySelector('button')).toBeNull();
    const clearLine = Array.from(fixed).find(el => el.textContent?.includes('Clear terminal input line'));
    expect(clearLine?.textContent).toContain('⌘⌫');
    expect(clearLine?.querySelector('button')).toBeNull();
    // Default palette row shows the current keycaps (⌘K + ⇧⌘P) and the action buttons.
    const palette = row('commandPalette');
    expect(palette.textContent).toContain('Command palette');
    expect(palette.textContent).toContain('⌘K');
    expect(palette.textContent).toContain('⇧⌘P');
    expect(palette.querySelector('[data-shortcut-edit="commandPalette"]')?.textContent).toContain('Edit');
    expect(palette.querySelector('[data-shortcut-add="commandPalette"]')).not.toBeNull();
    expect(palette.querySelector('[data-shortcut-unbind="commandPalette"]')).not.toBeNull();
    expect(palette.querySelector('[data-shortcut-reset="commandPalette"]')).toBeNull();
    // T66: the two unseen-navigation actions are editable rows in Sessions.
    const previousUnseen = row('previousUnseen');
    expect(previousUnseen.textContent).toContain('Previous unread session');
    expect(previousUnseen.textContent).toContain('⌥⇧↑');
    expect(previousUnseen.querySelector('[data-shortcut-edit="previousUnseen"]')).not.toBeNull();
    const nextUnseen = row('nextUnseen');
    expect(nextUnseen.textContent).toContain('Next unread session');
    expect(nextUnseen.textContent).toContain('⌥⇧↓');
    // No Reset buttons and no Custom badges at defaults; count is "All defaults".
    expect(container.querySelectorAll('[data-shortcut-reset]')).toHaveLength(0);
    expect(container.querySelectorAll('.shortcut-edit-row .badge')).toHaveLength(0);
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('All defaults');
    expect(button('[data-shortcut-reset-all]').disabled).toBe(true);

    // Fixed rows carry a Fixed badge, real keycaps and no interactive controls.
    for (const fixedRow of Array.from(fixed)) {
      expect(fixedRow.textContent, fixedRow.getAttribute('data-shortcut-row') ?? '').toContain('Fixed');
      expect(fixedRow.querySelectorAll('button')).toHaveLength(0);
      expect(fixedRow.querySelectorAll('kbd.shortcut-key').length).toBeGreaterThan(0);
    }
    const zoom = row('fixed:zoom');
    expect(zoom.textContent).toContain('⌘=');
    expect(zoom.textContent).toContain('⌘0');
    const stop = row('fixed:stopTurn');
    expect(stop.textContent).toContain('Esc');
    expect(stop.textContent).toContain('Ctrl+G');
    const composer = row('composerQueue');
    expect(composer.textContent).toContain('⌥Enter');
    expect(composer.querySelector('[data-shortcut-edit="composerQueue"]')).not.toBeNull();
    expect(row('fixed:composerSlash').textContent).toContain('Fixed');
    // Fixed rows are not editable: no edit button selectors exist for them.
    expect(container.querySelector('[data-shortcut-edit="fixed:zoom"]')).toBeNull();
  });

  const search = () => container.querySelector<HTMLInputElement>('[aria-label="Filter keyboard shortcuts"]')!;
  const find = () => button('[aria-label="Find by key"]');
  const visible = () => Array.from(container.querySelectorAll<HTMLElement>('[data-shortcut-row]'),
    (node) => node.dataset.shortcutRow);
  function filterKey(key: string, init: KeyboardEventInit = {}) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...init });
    act(() => { search().dispatchEvent(event); });
    return event;
  }

  it('matches text and one key at a time, never firing a shortcut or saving preferences', () => {
    renderPanel({ terminalLeader: ['F3'] });
    const shell = vi.fn();
    window.addEventListener('keydown', shell);
    try {
      act(() => setFieldValue(search(), 'terminal prefix', 15));
      expect(visible()).toEqual(['terminalLeader']);
      click(find());
      expect(document.activeElement).toBe(search());
      expect(find().getAttribute('aria-pressed')).toBe('true');
      expect(search().readOnly).toBe(true);
      expect(container.querySelector('.shortcut-filter-count')?.textContent).toContain('Esc cancels');
      expect(filterKey('Meta', { metaKey: true }).defaultPrevented).toBe(false);
      expect(filterKey('k', { metaKey: true, code: 'KeyK' }).defaultPrevented).toBe(true);
      expect(filterKey('k', { metaKey: true, code: 'KeyK', repeat: true }).defaultPrevented).toBe(true);
      expect(search().value).toBe('⌘K');
      expect(find().getAttribute('aria-pressed')).toBe('false');
      expect(visible()).toEqual(['commandPalette']);
      expect(search().selectionEnd).toBe(2);
      expect(shell).not.toHaveBeenCalled();
      click(find());
      filterKey('F3', { code: 'F3' });
      expect(visible()).toEqual(['terminalLeader']);
      click(find());
      filterKey('F4', { code: 'F4' });
      expect(visible()).toEqual([]);
      expect(container.querySelector('.shortcut-filter-count')?.textContent).toBe('No shortcuts match');
      click(button('[aria-label="Clear shortcut filter"]'));
      expect(visible()).toHaveLength(86);
      expect(visible()).toContain('toggleDock');
      expect(visible()).toContain('newTerminal');
      expect(document.activeElement).toBe(search());
      expect(changes).toEqual([]);
      expect(toasts).toEqual([]);
    } finally {
      window.removeEventListener('keydown', shell);
    }
  });

  it('cancels key lookup without changing the previous search and leaves Tab, IME and focus alone', () => {
    renderPanel();
    act(() => setFieldValue(search(), 'New session', 11));
    const before = visible();
    expect(before).toContain('newSession');
    for (const [key, init, prevented] of [
      ['Escape', {}, true], ['Tab', {}, false], ['Tab', { shiftKey: true }, false],
      ['k', { metaKey: true, isComposing: true }, false], ['x', { ctrlKey: true, altKey: true }, false],
    ] as const) {
      click(find());
      expect(filterKey(key, init).defaultPrevented).toBe(prevented);
      expect(search().readOnly).toBe(false);
      expect(search().value).toBe('New session');
      expect(visible()).toEqual(before);
    }
    click(find());
    filterKey('s');
    expect(search().value).toBe('');
    expect(search().readOnly).toBe(true);
    expect(visible()).toEqual(before);
    act(() => search().blur());
    expect(search().readOnly).toBe(false);
    expect(search().value).toBe('New session');
    click(find());
    filterKey('Backspace');
    expect(search().value).toBe('');
    expect(visible()).toHaveLength(86);
    expect(visible()).toContain('toggleDock');
    expect(visible()).toContain('newTerminal');
    expect(changes).toEqual([]);
  });

  it('scopes lookup to the focused field and expires it after a window change or inactivity', () => {
    vi.useFakeTimers();
    try {
      renderPanel();
      click(find());
      expect(press({ key: 'k', metaKey: true }).defaultPrevented).toBe(false);
      expect(search().readOnly).toBe(true);
      act(() => { window.dispatchEvent(new Event('blur')); });
      expect(search().readOnly).toBe(false);
      click(find());
      act(() => { vi.advanceTimersByTime(SHORTCUT_SEARCH_TIMEOUT); });
      expect(search().readOnly).toBe(false);
      click(find());
      act(() => { document.dispatchEvent(new Event('visibilitychange')); });
      expect(search().readOnly).toBe(false);
      click(find());
      act(() => { root.render(null); });
      expect(vi.getTimerCount()).toBe(0);
      expect(changes).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });

  it('keeps lookup and editing separate and refocuses the filter if a changed row disappears', async () => {
    renderPanel({ terminalLeader: ['F3'] });
    click(find());
    filterKey('F3');
    click(button('[data-shortcut-edit="terminalLeader"]'));
    expect(search().disabled).toBe(true);
    expect(find().disabled).toBe(true);
    press({ key: 'F4', code: 'F4' });
    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    expect(lastOverrides()).toEqual({ terminalLeader: ['F4'] });
    expect(visible()).toEqual([]);
    expect(search().disabled).toBe(false);
    expect(document.activeElement).toBe(search());
    filterKey('Escape');
    expect(visible()).toContain('terminalLeader');
    expect(changes).toHaveLength(1);
  });

  it('records one terminal leader, reports conflicts accessibly and supports row and global reset', () => {
    renderPanel();
    const target = row('terminalLeader');
    expect(target.textContent).toContain('Not bound');
    expect(paletteSettings('terminal prefix')[0]).toMatchObject({ label: 'Terminal leader', tab: 'shortcuts' });
    expect(settingsTarget(container, 'Terminal leader')).toBe(target);
    const edit = () => button('[data-shortcut-edit="terminalLeader"]');
    expect(edit().getAttribute('aria-label')).toBe('Record Terminal leader shortcut');
    expect(target.querySelector('[data-shortcut-add]')).toBeNull();
    click(edit());
    press({ key: 'l', code: 'KeyL', ctrlKey: true });
    expect(target.querySelector('[role="alert"]')?.textContent).toContain('Focus composer');
    expect(changes).toHaveLength(0);
    press({ key: 'F2', code: 'F2' });
    expect(lastOverrides()).toEqual({ terminalLeader: ['F2'] });
    expect(target.querySelector('[role="alert"]')).toBeNull();
    expect(target.querySelector('[data-shortcut-add]')).toBeNull();
    click(button('[data-shortcut-reset="terminalLeader"]'));
    expect(lastOverrides()).toEqual({});
    expect(target.textContent).toContain('Not bound');
    click(edit());
    press({ key: 'y', code: 'KeyY', ctrlKey: true });
    expect(lastOverrides()).toEqual({ terminalLeader: ['Ctrl+Y'] });
    click(button('[data-shortcut-reset-all]'));
    expect(lastOverrides()).toEqual({});
    expect(target.querySelector('[data-shortcut-reset]')).toBeNull();
  });

  it('records opt-in queue priority and send in place bindings without changing normal Enter', () => {
    renderPanel();
    for (const action of ['composerQueueFirst', 'composerInPlace']) {
      expect(row(action).textContent).toContain('Not bound');
    }
    click(button('[data-shortcut-edit="composerQueueFirst"]'));
    press({ key: 'F2', code: 'F2' });
    click(button('[data-shortcut-edit="composerInPlace"]'));
    press({ key: 'F3', code: 'F3' });
    expect(lastOverrides()).toEqual({ composerQueueFirst: ['F2'], composerInPlace: ['F3'] });
    expect(row('composerSend').querySelector('.shortcut-key-button')?.textContent).toBe('Enter');
  });

  it('moves Enter to newline, rejects conflicts and protects the assignment from a single-row reset', () => {
    renderPanel();
    click(button('[data-shortcut-edit="composerNewline"]'));
    press({ key: 'Enter', code: 'Enter' });
    expect(row('composerNewline').textContent).toContain('Send prompt');
    expect(lastOverrides()).toBeNull();
    press({ key: 'Escape' });
    click(button('[data-shortcut-unbind="composerSend"]'));
    click(button('[data-shortcut-edit="composerNewline"]'));
    press({ key: 'Enter', code: 'Enter' });
    expect(lastOverrides()).toEqual({ composerSend: [], composerNewline: ['Enter'] });
    const saved = changes.length;
    click(button('[data-shortcut-reset="composerSend"]'));
    expect(row('composerSend').textContent).toContain('Insert newline');
    expect(changes).toHaveLength(saved);
  });

  it('replaces and disables only session Find keys, with independent resets', () => {
    renderPanel();
    expect(row('findNext').textContent).toContain('⌘G');
    expect(row('findPrevious').textContent).toContain('⇧⌘G');
    click(button('[data-shortcut-edit="findNext"]'));
    press({ key: 'F3', code: 'F3' });
    expect(lastOverrides()).toEqual({ findNext: ['F3'] });
    expect(row('findNext').textContent).toContain('F3');
    expect(row('findNext').textContent).not.toContain('⌘G');
    click(button('[data-shortcut-unbind="findPrevious"]'));
    expect(lastOverrides()).toEqual({ findNext: ['F3'], findPrevious: [] });
    expect(row('findPrevious').textContent).toContain('Not bound');
    expect(row('fixed:findNextPrev').textContent).toContain('⇧⌘G');
    click(button('[data-shortcut-reset="findNext"]'));
    expect(lastOverrides()).toEqual({ findPrevious: [] });
    click(button('[data-shortcut-reset="findPrevious"]'));
    expect(lastOverrides()).toEqual({});
  });

  it('records a replacement chord, saves immediately, and Reset restores the default', () => {
    renderPanel();
    click(button('[data-shortcut-edit="commandPalette"]'));
    expect(row('commandPalette').classList.contains('is-recording')).toBe(true);
    expect(row('commandPalette').textContent).toContain('Recording');
    expect(row('commandPalette').textContent).toContain('Press keys…');
    expect(button('[data-shortcut-cancel]').textContent).toContain('Cancel');

    // ⌥⌘P (code KeyP, key 'π' would be produced with Option on macOS — the
    // recorder uses event.code so it still captures P).
    press({ key: 'π', code: 'KeyP', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({ commandPalette: ['Mod+Alt+P'] });
    const palette = row('commandPalette');
    expect(palette.classList.contains('is-recording')).toBe(false);
    expect(palette.textContent).toContain('⌥⌘P');
    expect(palette.textContent).not.toContain('⇧⌘P');
    expect(palette.textContent).not.toContain('⌘K');
    expect(palette.textContent).toContain('Custom');
    expect(palette.querySelector('[data-shortcut-reset="commandPalette"]')).not.toBeNull();
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('1 customized');
    expect(button('[data-shortcut-reset-all]').disabled).toBe(false);

    click(button('[data-shortcut-reset="commandPalette"]'));
    expect(lastOverrides()).toEqual({});
    expect(row('commandPalette').textContent).toContain('⌘K');
    expect(row('commandPalette').textContent).toContain('⇧⌘P');
    expect(row('commandPalette').textContent).not.toContain('Custom');
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('All defaults');
    expect(button('[data-shortcut-reset-all]').disabled).toBe(true);
  });

  it('records a third chord with Add, then replaces one slot via its keycap', () => {
    renderPanel();
    click(button('[data-shortcut-add="commandPalette"]'));
    expect(row('commandPalette').textContent).toContain('Recording');
    press({ key: 'P', code: 'KeyP', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      commandPalette: ['Mod+K', 'Mod+Shift+P', 'Mod+Alt+P'],
    });
    const palette = row('commandPalette');
    const keycaps = Array.from(palette.querySelectorAll<HTMLButtonElement>('.shortcut-key-button'));
    expect(keycaps.map((el) => el.textContent)).toEqual(['⌘K', '⇧⌘P', '⌥⌘P']);
    // Three chords is below the four-chord ceiling, so Add stays available.
    expect(palette.querySelector('[data-shortcut-add="commandPalette"]')).not.toBeNull();
    expect(palette.querySelectorAll('[data-shortcut-edit="commandPalette"]')).toHaveLength(1);

    // Clicking the second keycap records a replacement for that slot only.
    click(keycaps[1]);
    expect(row('commandPalette').textContent).toContain('Recording');
    press({ key: 'Y', code: 'KeyY', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      commandPalette: ['Mod+K', 'Mod+Alt+Y', 'Mod+Alt+P'],
    });
    expect(
      Array.from(row('commandPalette').querySelectorAll('.shortcut-key-button')).map(
        (el) => el.textContent,
      ),
    ).toEqual(['⌘K', '⌥⌘Y', '⌥⌘P']);

    // Clicking the first keycap records a replacement for the first slot.
    click(row('commandPalette').querySelectorAll<HTMLButtonElement>('.shortcut-key-button')[0]);
    press({ key: 'I', code: 'KeyI', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      commandPalette: ['Mod+Alt+I', 'Mod+Alt+Y', 'Mod+Alt+P'],
    });
    // Reset restores all default chords.
    click(button('[data-shortcut-reset="commandPalette"]'));
    expect(lastOverrides()).toEqual({});
    expect(
      Array.from(row('commandPalette').querySelectorAll('.shortcut-key-button')).map(
        (el) => el.textContent,
      ),
    ).toEqual(['⌘K', '⇧⌘P']);
  });

  it('Edit on a multi-chord action replaces all its chords; a keycap click replaces one slot', () => {
    renderPanel();
    // newSession defaults to ⌘T + ⌘N → Edit records one replacement chord.
    click(button('[data-shortcut-edit="newSession"]'));
    expect(row('newSession').textContent).toContain('replaces all chords');
    expect(row('newSession').textContent).toContain('Recording');
    // Both default keycaps are hidden while replacing all chords.
    expect(row('newSession').querySelectorAll('.shortcut-key-button')).toHaveLength(0);
    press({ key: 'N', code: 'KeyN', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({ newSession: ['Mod+Alt+N'] });
    expect(row('newSession').textContent).toContain('⌥⌘N');
    expect(row('newSession').textContent).not.toContain('⌘T');
    expect(
      Array.from(row('newSession').querySelectorAll('.shortcut-key-button')).map(
        (el) => el.textContent,
      ),
    ).toEqual(['⌥⌘N']);
    // Conflicting replace-all still names the other action and changes nothing.
    click(button('[data-shortcut-edit="newSession"]'));
    press({ key: 'b', code: 'KeyB', metaKey: true });
    expect(row('newSession').querySelector('[role="alert"]')?.textContent).toContain('Home');
    expect(lastOverrides()).toEqual({ newSession: ['Mod+Alt+N'] });
    press({ key: 'Escape', code: 'Escape' });
    expect(row('newSession').classList.contains('is-recording')).toBe(false);

    // Reset restores both defaults; clicking one keycap replaces only that slot.
    click(button('[data-shortcut-reset="newSession"]'));
    expect(lastOverrides()).toEqual({});
    const keycaps = row('newSession').querySelectorAll<HTMLButtonElement>('.shortcut-key-button');
    expect(Array.from(keycaps).map((el) => el.textContent)).toEqual(['⌘T', '⌘N']);
    click(keycaps[1]);
    expect(row('newSession').textContent).not.toContain('replaces all chords');
    press({ key: 'N', code: 'KeyN', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({ newSession: ['Mod+T', 'Mod+Alt+N'] });
    expect(
      Array.from(row('newSession').querySelectorAll('.shortcut-key-button')).map((el) => el.textContent),
    ).toEqual(['⌘T', '⌥⌘N']);
  });

  it('refuses conflicts with another action inline + toast, stays recording, and never saves', () => {
    renderPanel();
    click(button('[data-shortcut-edit="commandPalette"]'));
    // ⌘B is Home's default.
    press({ key: 'b', code: 'KeyB', metaKey: true });
    expect(changes).toHaveLength(0);
    expect(row('commandPalette').classList.contains('is-recording')).toBe(true);
    const error = row('commandPalette').querySelector('[role="alert"]');
    expect(error?.textContent).toContain('Home');
    expect(error?.textContent).toContain('⌘B');
    expect(error?.textContent).toContain('already used');
    expect(toasts).toHaveLength(1);
    expect(toasts[0]).toMatchObject({ kind: 'error' });
    expect(toasts[0]?.text).toContain('Home');
    // The default chords are still intact — a rejected recording never writes.
    expect(lastOverrides()).toBeNull();

    // A reserved chord is refused too, naming the reservation.
    press({ key: 'q', code: 'KeyQ', metaKey: true });
    expect(changes).toHaveLength(0);
    expect(row('commandPalette').textContent).toContain('reserved');
    expect(toasts[toasts.length - 1]?.kind).toBe('error');

    // A modifier-less printable key is refused as invalid.
    press({ key: 'p', code: 'KeyP' });
    expect(changes).toHaveLength(0);
    expect(row('commandPalette').textContent).toMatch(/modifier/);

    // Esc cancels: recording ends, the inline error clears, nothing is saved.
    const escape = press({ key: 'Escape', code: 'Escape' });
    expect(escape.defaultPrevented).toBe(true);
    expect(row('commandPalette').classList.contains('is-recording')).toBe(false);
    expect(row('commandPalette').querySelector('[role="alert"]')).toBeNull();
    expect(changes).toHaveLength(0);
    expect(row('commandPalette').textContent).toContain('⌘K');
    expect(row('commandPalette').textContent).toContain('⇧⌘P');

    // A valid chord after the conflict saves normally and clears the error.
    click(button('[data-shortcut-edit="commandPalette"]'));
    press({ key: 'b', code: 'KeyB', metaKey: true });
    expect(row('commandPalette').querySelector('[role="alert"]')).not.toBeNull();
    press({ key: 'P', code: 'KeyP', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({ commandPalette: ['Mod+Alt+P'] });
    expect(row('commandPalette').querySelector('[role="alert"]')).toBeNull();
    expect(row('commandPalette').textContent).toContain('⌥⌘P');
  });

  it('moves a navigation shortcut only after explicit approval and protects it against silent reclaim', () => {
    renderPanel({ quickOpen: ['Mod+P', 'F2'] });
    click(button('[data-shortcut-edit="quickOpen"]'));
    press({ key: 'k', code: 'KeyK', metaKey: true });
    const move = button('[data-shortcut-move="quickOpen"]');
    const alert = row('quickOpen').querySelector('[role="alert"]')!;
    expect(move.getAttribute('aria-describedby')).toBe(alert.id);
    expect(alert.textContent).toContain('in place of ⌘P');
    expect(alert.textContent).toContain('keeps ⇧⌘P');
    expect(document.activeElement).not.toBe(move);
    expect(press({ key: 'Tab' }).defaultPrevented).toBe(false);
    act(() => move.focus());
    const held = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, repeat: true });
    act(() => { move.dispatchEvent(held); });
    expect(held.defaultPrevented).toBe(true);
    expect(changes).toEqual([]);
    click(move);
    expect(changes).toHaveLength(1);
    expect(lastOverrides()).toEqual({ commandPalette: ['Mod+Shift+P'], quickOpen: ['Mod+K', 'F2'] });
    expect(row('commandPalette').querySelector('[data-shortcut-keycap]')?.textContent).toBe('⇧⌘P');
    expect(row('quickOpen').querySelector('[data-shortcut-keycap]')?.textContent).toBe('⌘K');
    expect(container.querySelector('[data-shortcut-move]')).toBeNull();
    click(button('[data-shortcut-reset="commandPalette"]'));
    expect(row('commandPalette').querySelector('[role="alert"]')?.textContent).toContain('Quick Open');
    expect(changes).toHaveLength(1);
    click(button('[data-shortcut-reset-all]'));
    expect(lastOverrides()).toEqual({});
  });

  it('dismisses a conflict with cancel, Esc, Backspace, focus loss or a permission dialog', () => {
    renderPanel();
    for (const mode of ['click', 'Escape', 'Backspace', 'blur', 'modal']) {
      click(button('[data-shortcut-add="commandPalette"]'));
      press({ key: 'p', metaKey: true });
      expect(container.querySelector('[data-shortcut-move]')).not.toBeNull();
      expect(row('commandPalette').textContent).toContain('will have no shortcut');
      if (mode === 'click') click(button('[data-shortcut-cancel]'));
      else if (mode === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
      else if (mode === 'modal') {
        const modal = document.createElement('div');
        modal.setAttribute('aria-modal', 'true');
        document.body.appendChild(modal);
        try {
          expect(press({ key: 'Enter' }).defaultPrevented).toBe(false);
        } finally {
          modal.remove();
        }
      } else press({ key: mode });
      expect(changes).toEqual([]);
      expect(container.querySelector('[data-shortcut-move]')).toBeNull();
      expect(row('commandPalette').classList.contains('is-recording')).toBe(false);
    }
  });

  it('does not offer to take an access, send, leader or reserved key', () => {
    renderPanel({ terminalLeader: ['F2'], composerSend: ['F3'] });
    click(button('[data-shortcut-edit="quickOpen"]'));
    for (const event of [
      { key: 'A', metaKey: true, shiftKey: true }, { key: 'F2' }, { key: 'F3' },
      { key: 'g', ctrlKey: true }, { key: 'q', metaKey: true },
    ]) {
      press(event);
      expect(row('quickOpen').querySelector('[role=alert]')).not.toBeNull();
      expect(container.querySelector('[data-shortcut-move]')).toBeNull();
      expect(changes).toEqual([]);
    }
  });

  it('cancels a review if another render supplies new assignments', () => {
    const save = vi.fn();
    const render = (keymapOverrides: KeymapOverrides) => act(() => root.render(createElement(ShortcutsPanel, {
      preferences: { keymapOverrides }, onChangePreferences: save,
    })));
    render({});
    click(button('[data-shortcut-edit="quickOpen"]'));
    press({ key: 'k', metaKey: true });
    const previous = button('[data-shortcut-move="quickOpen"]');
    render({ commandPalette: ['F8'] });
    expect(container.querySelector('[data-shortcut-move]')).toBeNull();
    expect(row('quickOpen').querySelector('[role=alert]')?.textContent).toContain('Shortcuts changed');
    click(previous);
    expect(save).not.toHaveBeenCalled();
  });

  it('cancels recording on Esc without touching the keymap, and captures keys before the shell', () => {
    renderPanel();
    const bubbleSpy = vi.fn();
    window.addEventListener('keydown', bubbleSpy);
    try {
      click(button('[data-shortcut-edit="commandPalette"]'));
      // Any key, including letters/Enter/Tab, is captured before App's bubble handler.
      const letter = press({ key: 'p', code: 'KeyP' });
      expect(letter.defaultPrevented).toBe(true);
      expect(bubbleSpy).not.toHaveBeenCalled();
      expect(changes).toHaveLength(0);
      const escape = press({ key: 'Escape', code: 'Escape' });
      expect(escape.defaultPrevented).toBe(true);
      expect(bubbleSpy).not.toHaveBeenCalled();
      expect(changes).toHaveLength(0);
      expect(row('commandPalette').classList.contains('is-recording')).toBe(false);
      // Once recording ends, the shell listener (bubble) sees keys again.
      act(() => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true }));
      });
      expect(bubbleSpy).toHaveBeenCalledTimes(1);
    } finally {
      window.removeEventListener('keydown', bubbleSpy);
    }
  });

  it('unbinds via the Unbind button and via Backspace while recording; Reset all clears every override', () => {
    renderPanel();
    // Unbind button on a default action.
    click(button('[data-shortcut-unbind="toggleHome"]'));
    expect(lastOverrides()).toEqual({ toggleHome: [] });
    expect(row('toggleHome').textContent).toContain('Not bound');
    expect(row('toggleHome').querySelector('[data-shortcut-unbind="toggleHome"]')).toBeNull();
    expect(row('toggleHome').querySelector('[data-shortcut-reset="toggleHome"]')).not.toBeNull();
    expect(row('toggleHome').querySelector('[data-shortcut-edit="toggleHome"]')?.textContent).toContain(
      'Record',
    );

    // Backspace while recording unbinds that action instead of recording a chord.
    click(button('[data-shortcut-edit="quickOpen"]'));
    const backspace = press({ key: 'Backspace', code: 'Backspace' });
    expect(backspace.defaultPrevented).toBe(true);
    expect(lastOverrides()).toEqual({ toggleHome: [], quickOpen: [] });
    expect(row('quickOpen').textContent).toContain('Not bound');
    expect(row('quickOpen').classList.contains('is-recording')).toBe(false);

    // Re-record an unbound action: Edit acts as "add the first chord".
    click(button('[data-shortcut-edit="quickOpen"]'));
    press({ key: 'P', code: 'KeyP', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      toggleHome: [],
      quickOpen: ['Mod+Alt+P'],
    });
    expect(row('quickOpen').textContent).toContain('⌥⌘P');
    expect(row('quickOpen').textContent).not.toContain('Not bound');
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('2 customized');

    // Delete while recording also unbinds.
    click(button('[data-shortcut-edit="quickOpen"]'));
    press({ key: 'Delete', code: 'Delete' });
    expect(lastOverrides()).toEqual({ toggleHome: [], quickOpen: [] });

    // This combination now belongs to the dedicated session close. It can
    // only be reassigned after explicitly unbinding that command.
    click(button('[data-shortcut-edit="closeTab"]'));
    press({ key: 'W', code: 'KeyW', metaKey: true, altKey: true });
    expect(row('closeTab').textContent).toContain('Close session tab');
    expect(lastOverrides()).toEqual({ toggleHome: [], quickOpen: [] });
    press({ key: 'Escape', code: 'Escape' });
    click(button('[data-shortcut-unbind="closeSessionTab"]'));
    expect(row('closeSessionTab').textContent).toContain('Not bound');

    // Reset all clears every override in one write, regardless of selection.
    click(button('[data-shortcut-edit="closeTab"]'));
    press({ key: 'W', code: 'KeyW', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      toggleHome: [],
      quickOpen: [],
      closeTab: ['Mod+Alt+W'],
      closeSessionTab: [],
    });
    click(button('[data-shortcut-reset-all]'));
    expect(lastOverrides()).toEqual({});
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('All defaults');
    expect(row('toggleHome').textContent).toContain('⌘B');
    expect(row('quickOpen').textContent).toContain('⌘P');
    expect(row('closeTab').textContent).toContain('⌘W');
    expect(row('closeSessionTab').textContent).toContain('⌥⌘W');
    expect(toasts.some((toast) => /reset/i.test(toast.text))).toBe(true);
    // Recording is not possible while Reset all is armed; button disabled at defaults.
    expect(button('[data-shortcut-reset-all]').disabled).toBe(true);
  });

  it('shows pre-existing overrides and unbinds from persisted preferences', () => {
    renderPanel({
      commandPalette: ['Mod+Alt+P'],
      toggleHome: [],
      newSession: ['Mod+T', 'Mod+Alt+N'],
    });
    expect(row('commandPalette').textContent).toContain('⌥⌘P');
    expect(row('commandPalette').textContent).toContain('Custom');
    expect(row('toggleHome').textContent).toContain('Not bound');
    expect(
      Array.from(row('newSession').querySelectorAll('.shortcut-key-button')).map(
        (el) => el.textContent,
      ),
    ).toEqual(['⌘T', '⌥⌘N']);
    // T50: a two-chord override still has room to add up to four.
    expect(row('newSession').querySelector('[data-shortcut-add="newSession"]')).not.toBeNull();
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('3 customized');

    // A conflicting override persisted outside the editor is ignored for display.
    act(() => root.unmount());
    root = createRoot(container);
    renderPanel({ commandPalette: ['Mod+B'] });
    expect(row('commandPalette').textContent).toContain('⌘K');
    expect(row('commandPalette').textContent).toContain('⇧⌘P');
    expect(row('commandPalette').textContent).not.toContain('Custom');
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('All defaults');
  });

  it('adds a third and fourth chord with Add, then hides Add at the four-chord limit', () => {
    renderPanel();
    const add = () => button('[data-shortcut-add="commandPalette"]');
    // The palette starts with two defaults (⌘K, ⇧⌘P); two Add recordings reach four.
    click(add());
    press({ key: 'P', code: 'KeyP', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      commandPalette: ['Mod+K', 'Mod+Shift+P', 'Mod+Alt+P'],
    });
    expect(row('commandPalette').querySelector('[data-shortcut-add="commandPalette"]')).not.toBeNull();
    click(add());
    press({ key: 'Y', code: 'KeyY', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      commandPalette: ['Mod+K', 'Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+Y'],
    });
    const keycaps = Array.from(
      row('commandPalette').querySelectorAll<HTMLButtonElement>('.shortcut-key-button'),
    );
    expect(keycaps.map((el) => el.textContent)).toEqual(['⌘K', '⇧⌘P', '⌥⌘P', '⌥⌘Y']);
    // At four chords Add disappears: the UI offers no path to a fifth chord.
    expect(row('commandPalette').querySelector('[data-shortcut-add="commandPalette"]')).toBeNull();
    // The bounded helper refuses a fifth chord and names the four-chord limit.
    const fifth = applyKeymapChord(lastOverrides() ?? {}, 'commandPalette', 'Mod+Alt+I', null, true);
    expect(fifth.ok).toBe(false);
    if (!fifth.ok) {
      expect(fifth.issue.kind).toBe('limit');
      expect(fifth.issue.message).toContain('4 shortcuts');
    }
    // Keycap click still replaces just that slot while at the limit.
    click(keycaps[3]);
    press({ key: 'U', code: 'KeyU', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({
      commandPalette: ['Mod+K', 'Mod+Shift+P', 'Mod+Alt+P', 'Mod+Alt+U'],
    });
    // Reset restores the two default chords and Add comes back.
    click(button('[data-shortcut-reset="commandPalette"]'));
    expect(lastOverrides()).toEqual({});
    expect(row('commandPalette').querySelector('[data-shortcut-add="commandPalette"]')).not.toBeNull();
    expect(
      Array.from(row('commandPalette').querySelectorAll('.shortcut-key-button')).map(
        (el) => el.textContent,
      ),
    ).toEqual(['⌘K', '⇧⌘P']);
  });

  it('removes a single chord with the per-chord × control, leaving the rest and unbinding on the last', () => {
    renderPanel();
    // Start from the two default chords and add two more to reach four.
    for (const [key, code] of [
      ['P', 'KeyP'],
      ['Y', 'KeyY'],
    ] as const) {
      click(button('[data-shortcut-add="commandPalette"]'));
      press({ key, code, metaKey: true, altKey: true });
    }
    const removeButtons = Array.from(
      row('commandPalette').querySelectorAll<HTMLButtonElement>('[data-shortcut-remove]'),
    );
    expect(removeButtons.map((el) => el.getAttribute('aria-label'))).toEqual([
      'Remove ⌘K from Command palette',
      'Remove ⇧⌘P from Command palette',
      'Remove ⌥⌘P from Command palette',
      'Remove ⌥⌘Y from Command palette',
    ]);
    // The remove control is a real, focusable button (keyboard/touch reachable).
    expect(removeButtons[1]?.tabIndex).toBe(0);
    expect(removeButtons[1]?.type).toBe('button');
    removeButtons[1]?.focus();
    expect(document.activeElement).toBe(removeButtons[1]);

    // Clicking × removes only that chord and never starts recording.
    click(removeButtons[1] ?? null);
    expect(row('commandPalette').classList.contains('is-recording')).toBe(false);
    expect(lastOverrides()).toEqual({
      commandPalette: ['Mod+K', 'Mod+Alt+P', 'Mod+Alt+Y'],
    });
    expect(
      Array.from(row('commandPalette').querySelectorAll('.shortcut-key-button')).map(
        (el) => el.textContent,
      ),
    ).toEqual(['⌘K', '⌥⌘P', '⌥⌘Y']);
    expect(row('commandPalette').textContent).toContain('Custom');
    expect(row('commandPalette').querySelector('[data-shortcut-add="commandPalette"]')).not.toBeNull();

    // Remove the first default (⌘K), then a custom chord: one custom chord stays.
    click(button('[data-shortcut-remove="commandPalette:0"]'));
    expect(lastOverrides()).toEqual({ commandPalette: ['Mod+Alt+P', 'Mod+Alt+Y'] });
    click(button('[data-shortcut-remove="commandPalette:1"]'));
    expect(lastOverrides()).toEqual({ commandPalette: ['Mod+Alt+P'] });
    expect(row('commandPalette').textContent).not.toContain('⌘K');
    expect(row('commandPalette').textContent).not.toContain('⇧⌘P');

    // Removing the last remaining chord leaves the action explicitly unbound.
    click(button('[data-shortcut-remove="commandPalette:0"]'));
    expect(lastOverrides()).toEqual({ commandPalette: [] });
    expect(row('commandPalette').textContent).toContain('Not bound');
    expect(row('commandPalette').querySelectorAll('[data-shortcut-remove]')).toHaveLength(0);
    expect(
      row('commandPalette').querySelector('[data-shortcut-edit="commandPalette"]')?.textContent,
    ).toContain('Record');
    expect(
      row('commandPalette').querySelector('[data-shortcut-reset="commandPalette"]'),
    ).not.toBeNull();
    expect(container.querySelector('.shortcuts-custom-count')?.textContent).toBe('1 customized');

    // Recording after the unbind adds the first chord again.
    click(button('[data-shortcut-edit="commandPalette"]'));
    press({ key: 'P', code: 'KeyP', metaKey: true, altKey: true });
    expect(lastOverrides()).toEqual({ commandPalette: ['Mod+Alt+P'] });

    // Reset restores the default chord.
    click(button('[data-shortcut-reset="commandPalette"]'));
    expect(lastOverrides()).toEqual({});
    expect(row('commandPalette').textContent).toContain('⌘K');
    expect(row('commandPalette').textContent).toContain('⇧⌘P');
    expect(row('commandPalette').textContent).not.toContain('Custom');
  });

  it('removes individual chords from a two-chord default and Reset restores both', () => {
    renderPanel();
    const keycaps = () =>
      Array.from(row('newSession').querySelectorAll('.shortcut-key-button')).map(
        (el) => el.textContent,
      );
    expect(keycaps()).toEqual(['⌘T', '⌘N']);
    const removes = Array.from(
      row('newSession').querySelectorAll<HTMLButtonElement>('[data-shortcut-remove]'),
    );
    expect(removes.map((el) => el.getAttribute('aria-label'))).toEqual([
      'Remove ⌘T from New session',
      'Remove ⌘N from New session',
    ]);
    // Remove the second default chord: the first stays, the row is Custom.
    click(removes[1] ?? null);
    expect(lastOverrides()).toEqual({ newSession: ['Mod+T'] });
    expect(keycaps()).toEqual(['⌘T']);
    expect(row('newSession').textContent).toContain('Custom');
    expect(row('newSession').querySelector('[data-shortcut-reset="newSession"]')).not.toBeNull();
    // Removing the remaining chord unbinds (same state as Unbind).
    click(button('[data-shortcut-remove="newSession:0"]'));
    expect(lastOverrides()).toEqual({ newSession: [] });
    expect(row('newSession').textContent).toContain('Not bound');
    expect(row('newSession').querySelectorAll('[data-shortcut-remove]')).toHaveLength(0);
    // Reset restores both default chords.
    click(button('[data-shortcut-reset="newSession"]'));
    expect(lastOverrides()).toEqual({});
    expect(keycaps()).toEqual(['⌘T', '⌘N']);
    expect(row('newSession').textContent).not.toContain('Custom');
  });
});
