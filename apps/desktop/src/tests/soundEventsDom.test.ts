// @vitest-environment jsdom
// T99 DOM tests: Settings → Notifications → Sound effects now offers a
// per-event select (Use sound pack / Default / Soft / Crisp / None) + a
// Preview button for Agent, Permissions, Questions and Errors, while the
// Interface row stays a toggle. Covers changes/persistence, preview mapping,
// None/volume-0 disabling, master pack affecting only “Use sound pack” rows,
// and legacy v1 sound toggles migrating into the selects.
import { act, createElement, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { NotificationsPanel } from '../components/SettingsPages';
import {
  DEFAULT_PREFERENCES,
  LEGACY_PREFS_STORAGE_KEY,
  PREFS_STORAGE_KEY,
  loadPreferences,
  savePreferences,
  type PreferenceStorage,
  type UiPreferences,
} from '../lib/preferences';
import { soundTones, type SoundEventKind } from '../lib/sounds';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const EVENT_LABELS: ReadonlyArray<readonly [SoundEventKind, string]> = [
  ['agent', 'Agent'],
  ['permissions', 'Permissions'],
  ['questions', 'Questions'],
  ['errors', 'Errors'],
];

interface AudioRun {
  frequencies: number[];
  gainValues: number[];
  connections: unknown[];
}

/** Minimal deterministic Web Audio stand-in; records each scheduled context. */
function installFakeAudio(): AudioRun[] {
  const runs: AudioRun[] = [];
  class FakeAudioContext {
    currentTime = 2;
    destination = { kind: 'destination' };
    private readonly run: AudioRun;
    constructor() {
      this.run = { frequencies: [], gainValues: [], connections: [] };
      runs.push(this.run);
    }
    createOscillator() {
      const run = this.run;
      return {
        type: 'sine',
        frequency: { setValueAtTime: (value: number) => run.frequencies.push(value) },
        connect: () => undefined,
        start: () => undefined,
        stop: () => undefined,
      };
    }
    createGain() {
      const run = this.run;
      return {
        gain: {
          setValueAtTime: (value: number) => run.gainValues.push(value),
          exponentialRampToValueAtTime: (value: number) => run.gainValues.push(value),
        },
        connect: (target: unknown) => run.connections.push(target),
      };
    }
    close() {
      return Promise.resolve();
    }
  }
  (window as unknown as { AudioContext: unknown }).AudioContext = FakeAudioContext;
  return runs;
}

function memoryStorage(initial: Record<string, string> = {}): PreferenceStorage & {
  data: Map<string, string>;
} {
  const data = new Map(Object.entries(initial));
  return {
    data,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
}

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

function soundSelect(container: HTMLElement, label: string): HTMLSelectElement {
  const element = container.querySelector<HTMLSelectElement>(`[aria-label="Sound for ${label}"]`);
  if (!element) throw new Error(`sound select not found: ${label}`);
  return element;
}

function previewButton(container: HTMLElement, label: string): HTMLButtonElement {
  const element = container.querySelector<HTMLButtonElement>(`[aria-label="Preview ${label} sound"]`);
  if (!element) throw new Error(`preview button not found: ${label}`);
  return element;
}

function masterPackSelect(container: HTMLElement): HTMLSelectElement {
  const element = container.querySelector<HTMLSelectElement>('[aria-label="Sound pack"]');
  if (!element) throw new Error('sound pack select not found');
  return element;
}

function volumeSlider(container: HTMLElement): HTMLInputElement {
  const element = container.querySelector<HTMLInputElement>('[aria-label="Sound volume"]');
  if (!element) throw new Error('sound volume slider not found');
  return element;
}

function masterPreviewButton(container: HTMLElement): HTMLButtonElement {
  const element = container.querySelector<HTMLButtonElement>('[aria-label="Preview sound pack"]');
  if (!element) throw new Error('master preview button not found');
  return element;
}

function click(element: HTMLElement): void {
  act(() => {
    element.click();
  });
}

function chooseSound(container: HTMLElement, label: string, value: string): void {
  act(() => {
    const element = soundSelect(container, label);
    element.value = value;
    element.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function chooseMasterPack(container: HTMLElement, value: string): void {
  act(() => {
    const element = masterPackSelect(container);
    element.value = value;
    element.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function setVolume(container: HTMLElement, value: string): void {
  act(() => {
    const element = volumeSlider(container);
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
    setter?.call(element, value);
    element.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function NotificationsHarness({
  initial,
  storage,
  onChange,
}: {
  initial?: Partial<UiPreferences>;
  storage: PreferenceStorage;
  onChange: (patch: Partial<UiPreferences>) => void;
}) {
  const [prefs, setPrefs] = useState<UiPreferences>(() =>
    initial === undefined
      ? loadPreferences(storage)
      : { ...DEFAULT_PREFERENCES, ...initial },
  );
  return createElement(NotificationsPanel, {
    preferences: prefs,
    onChangePreferences: (patch: Partial<UiPreferences>) => {
      onChange(patch);
      setPrefs((previous) => {
        const next = { ...previous, ...patch };
        savePreferences(next, storage);
        return next;
      });
    },
    permission: 'unknown',
    onRequestPermission: () => undefined,
  });
}

describe('Settings → Notifications — per-event sound choices (T99)', () => {
  let container: HTMLDivElement;
  let root: Root;
  let changes: Array<Partial<UiPreferences>>;
  let storage: ReturnType<typeof memoryStorage>;
  let runs: AudioRun[];

  beforeEach(() => {
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
    changes = [];
    storage = memoryStorage();
    runs = installFakeAudio();
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    delete (window as unknown as { AudioContext?: unknown }).AudioContext;
    vi.restoreAllMocks();
  });

  function render(initial?: Partial<UiPreferences>) {
    act(() => {
      root.render(
        createElement(NotificationsHarness, {
          initial,
          storage,
          onChange: (patch: Partial<UiPreferences>) => changes.push(patch),
        }),
      );
    });
  }

  function rerender(initial?: Partial<UiPreferences>) {
    act(() => root.unmount());
    root = createRoot(container);
    render(initial);
  }

  it('renders the four event selects + previews with Use sound pack defaults, helper copy, and the Interface toggle', () => {
    render();
    const sound = container.querySelector('[aria-label="Sound effects"]') as HTMLElement;
    if (!sound) throw new Error('sound effects group not found');
    expect(rowTitles(sound)).toEqual(['Agent', 'Permissions', 'Questions', 'Errors', 'Interface']);
    for (const [, label] of EVENT_LABELS) {
      const select = soundSelect(container, label);
      expect(select.getAttribute('aria-label')).toBe(`Sound for ${label}`);
      expect(select.value).toBe('pack');
      expect(Array.from(select.options).map((option) => [option.value, option.textContent])).toEqual([
        ['pack', 'Use sound pack — Default'],
        ['default', 'Default'],
        ['soft', 'Soft'],
        ['crisp', 'Crisp'],
        ['none', 'None'],
      ]);
      const preview = previewButton(container, label);
      expect(preview.textContent).toContain('Preview');
      expect(preview.disabled).toBe(false);
      expect(preview.getAttribute('title')).toBe(`Preview the ${label} chime for this event.`);
      // Every event row has exactly one select + one preview, no on/off switch.
      const row = rowByTitle(sound, label);
      expect(row.querySelectorAll('select')).toHaveLength(1);
      expect(row.querySelectorAll('button[role="switch"]')).toHaveLength(0);
    }
    // Interface stays the single toggle in the group.
    expect(sound.querySelectorAll('button[role="switch"]')).toHaveLength(1);
    const interfaceSwitch = rowByTitle(sound, 'Interface').querySelector<HTMLButtonElement>(
      'button[role="switch"]',
    );
    expect(interfaceSwitch?.getAttribute('aria-label')).toBe('Sound effect: Interface');
    expect(interfaceSwitch?.getAttribute('aria-checked')).toBe('false');
    // Helper copy names the current master pack; hint explains disabled previews.
    expect(container.querySelector('#sound-events-note')?.textContent?.replace(/\s+/g, ' ').trim()).toBe(
      'Choose a chime for each event. “Use sound pack” follows the Sound pack below (currently Default).',
    );
    expect(container.querySelector('#sound-events-hint')?.textContent?.replace(/\s+/g, ' ').trim()).toBe(
      'Preview is off for None or at 0 volume. Interface chimes follow the master pack.',
    );
    // Master pack + volume controls remain.
    expect(masterPackSelect(container).value).toBe('default');
    expect(volumeSlider(container).value).toBe('100');
    expect(masterPreviewButton(container).disabled).toBe(false);
  });

  it('persists each event choice independently with the full soundByEvent map', () => {
    render();
    chooseSound(container, 'Agent', 'soft');
    expect(changes.at(-1)).toEqual({
      soundByEvent: { agent: 'soft', permissions: 'pack', questions: 'pack', errors: 'pack' },
    });
    chooseSound(container, 'Permissions', 'none');
    expect(changes.at(-1)).toEqual({
      soundByEvent: { agent: 'soft', permissions: 'none', questions: 'pack', errors: 'pack' },
    });
    chooseSound(container, 'Questions', 'crisp');
    expect(changes.at(-1)).toEqual({
      soundByEvent: { agent: 'soft', permissions: 'none', questions: 'crisp', errors: 'pack' },
    });
    chooseSound(container, 'Errors', 'default');
    expect(changes.at(-1)).toEqual({
      soundByEvent: { agent: 'soft', permissions: 'none', questions: 'crisp', errors: 'default' },
    });
    // Each change wrote a full, valid v2 preference blob (nothing else changed).
    const saved = JSON.parse(storage.data.get(PREFS_STORAGE_KEY) ?? '{}');
    expect(saved.soundByEvent).toEqual({
      agent: 'soft',
      permissions: 'none',
      questions: 'crisp',
      errors: 'default',
    });
    expect(saved.soundPack).toBe('default');
    expect(saved.soundVolume).toBe(100);
    expect(saved.soundInterface).toBe(false);
    expect(saved.notifyAgent).toBe(true);
    // Selections are reflected in the controlled UI.
    expect(soundSelect(container, 'Agent').value).toBe('soft');
    expect(soundSelect(container, 'Permissions').value).toBe('none');
    expect(soundSelect(container, 'Questions').value).toBe('crisp');
    expect(soundSelect(container, 'Errors').value).toBe('default');
  });

  it('previews the selected motif per event; None disables only that row’s preview', () => {
    render({
      soundPack: 'default',
      soundVolume: 50,
      soundByEvent: { agent: 'soft', permissions: 'none', questions: 'crisp', errors: 'default' },
    });

    const expectPreviewMatches = (label: string, expected: readonly number[]) => {
      runs.length = 0;
      click(previewButton(container, label));
      expect(runs).toHaveLength(1);
      expect(runs[0]!.frequencies).toEqual([...expected]);
      expect(runs[0]!.gainValues[0]).toBeCloseTo(0.5, 6);
    };
    expectPreviewMatches('Agent', soundTones('agent', 'soft').map((tone) => tone.frequency));
    expectPreviewMatches(
      'Questions',
      soundTones('questions', 'crisp').map((tone) => tone.frequency),
    );
    expectPreviewMatches('Errors', soundTones('errors', 'default').map((tone) => tone.frequency));

    // Permissions is None: preview disabled with a hint and clicking it is silent.
    const permissionsPreview = previewButton(container, 'Permissions');
    expect(permissionsPreview.disabled).toBe(true);
    expect(permissionsPreview.getAttribute('title')).toContain('None');
    runs.length = 0;
    click(permissionsPreview);
    expect(runs).toHaveLength(0);
    // The other rows remain enabled.
    expect(previewButton(container, 'Agent').disabled).toBe(false);
    expect(previewButton(container, 'Questions').disabled).toBe(false);
    expect(previewButton(container, 'Errors').disabled).toBe(false);

    // Switching Agent to None disables its preview; switching back re-enables it
    // and auditions the new choice.
    chooseSound(container, 'Agent', 'none');
    expect(previewButton(container, 'Agent').disabled).toBe(true);
    expect(changes.at(-1)).toEqual({
      soundByEvent: { agent: 'none', permissions: 'none', questions: 'crisp', errors: 'default' },
    });
    runs.length = 0;
    click(previewButton(container, 'Agent'));
    expect(runs).toHaveLength(0);
    chooseSound(container, 'Agent', 'default');
    expect(previewButton(container, 'Agent').disabled).toBe(false);
    expectPreviewMatches('Agent', soundTones('agent', 'default').map((tone) => tone.frequency));
  });

  it('changes the master pack for “Use sound pack” rows only; pinned choices ignore it', () => {
    render({
      soundPack: 'default',
      soundVolume: 100,
      soundByEvent: { agent: 'pack', permissions: 'soft', questions: 'crisp', errors: 'none' },
    });
    chooseMasterPack(container, 'crisp');
    expect(changes.at(-1)).toEqual({ soundPack: 'crisp' });
    expect(soundSelect(container, 'Agent').value).toBe('pack');
    expect(soundSelect(container, 'Permissions').value).toBe('soft');
    expect(soundSelect(container, 'Questions').value).toBe('crisp');
    expect(soundSelect(container, 'Errors').value).toBe('none');
    // The “Use sound pack” option label + helper note now name Crisp.
    expect(Array.from(soundSelect(container, 'Agent').options)[0]!.textContent).toBe(
      'Use sound pack — Crisp',
    );
    expect(container.querySelector('#sound-events-note')?.textContent).toContain('currently Crisp');
    expect(JSON.parse(storage.data.get(PREFS_STORAGE_KEY) ?? '{}').soundByEvent).toEqual({
      agent: 'pack',
      permissions: 'soft',
      questions: 'crisp',
      errors: 'none',
    });

    // Agent follows the new master pack → crisp's Agent motif.
    runs.length = 0;
    click(previewButton(container, 'Agent'));
    expect(runs[0]!.frequencies).toEqual(soundTones('agent', 'crisp').map((tone) => tone.frequency));
    // Permissions stays pinned to Soft → soft's Permissions motif.
    runs.length = 0;
    click(previewButton(container, 'Permissions'));
    expect(runs[0]!.frequencies).toEqual(
      soundTones('permissions', 'soft').map((tone) => tone.frequency),
    );
    // The master “Preview sound pack” auditions the master pack's Agent motif
    // even though the Agent row currently follows it and other rows differ.
    runs.length = 0;
    click(masterPreviewButton(container));
    expect(runs[0]!.frequencies).toEqual(soundTones('agent', 'crisp').map((tone) => tone.frequency));

    // Switch Agent to a pinned pack, then change master again: Agent must not move.
    chooseSound(container, 'Agent', 'default');
    chooseMasterPack(container, 'soft');
    runs.length = 0;
    click(previewButton(container, 'Agent'));
    expect(runs[0]!.frequencies).toEqual(
      soundTones('agent', 'default').map((tone) => tone.frequency),
    );
  });

  it('volume 0 is a true mute: every preview is disabled with a hint and creates no audio', () => {
    render({ soundVolume: 0 });
    for (const [, label] of EVENT_LABELS) {
      const preview = previewButton(container, label);
      expect(preview.disabled).toBe(true);
      expect(preview.getAttribute('title')).toBe('Volume is 0 — raise it to preview.');
    }
    expect(masterPreviewButton(container).disabled).toBe(true);
    expect(volumeSlider(container).getAttribute('aria-valuetext')).toBe('Muted');
    runs.length = 0;
    for (const [, label] of EVENT_LABELS) click(previewButton(container, label));
    click(masterPreviewButton(container));
    expect(runs).toHaveLength(0);

    // Raising the volume re-enables previews and applies the master gain.
    setVolume(container, '40');
    expect(changes.at(-1)).toEqual({ soundVolume: 40 });
    expect(volumeSlider(container).getAttribute('aria-valuetext')).toBe('40%');
    for (const [, label] of EVENT_LABELS) {
      expect(previewButton(container, label).disabled).toBe(false);
    }
    expect(masterPreviewButton(container).disabled).toBe(false);
    runs.length = 0;
    click(previewButton(container, 'Errors'));
    expect(runs[0]!.frequencies).toEqual(
      soundTones('errors', 'default').map((tone) => tone.frequency),
    );
    expect(runs[0]!.gainValues[0]).toBeCloseTo(0.4, 6);

    // Returning to 0 mutes again.
    setVolume(container, '0');
    expect(changes.at(-1)).toEqual({ soundVolume: 0 });
    expect(previewButton(container, 'Agent').disabled).toBe(true);
    expect(volumeSlider(container).getAttribute('aria-valuetext')).toBe('Muted');
  });

  it('restores persisted choices and master pack/volume after a remount (storage round-trip)', () => {
    render();
    chooseSound(container, 'Agent', 'soft');
    chooseSound(container, 'Permissions', 'none');
    chooseSound(container, 'Questions', 'crisp');
    chooseSound(container, 'Errors', 'default');
    chooseMasterPack(container, 'crisp');
    setVolume(container, '35');

    // Simulate an app restart: fresh root, fresh state loaded from storage.
    rerender();
    expect(soundSelect(container, 'Agent').value).toBe('soft');
    expect(soundSelect(container, 'Permissions').value).toBe('none');
    expect(soundSelect(container, 'Questions').value).toBe('crisp');
    expect(soundSelect(container, 'Errors').value).toBe('default');
    expect(masterPackSelect(container).value).toBe('crisp');
    expect(volumeSlider(container).value).toBe('35');
    expect(volumeSlider(container).getAttribute('aria-valuetext')).toBe('35%');
    expect(Array.from(soundSelect(container, 'Agent').options)[0]!.textContent).toBe(
      'Use sound pack — Crisp',
    );
    // The restored choices really play: Agent is pinned Soft; Errors pins Default.
    runs.length = 0;
    click(previewButton(container, 'Agent'));
    expect(runs[0]!.frequencies).toEqual(soundTones('agent', 'soft').map((tone) => tone.frequency));
    expect(runs[0]!.gainValues[0]).toBeCloseTo(0.35, 6);
    expect(previewButton(container, 'Permissions').disabled).toBe(true);
  });

  it('migrates legacy v1 sound toggles into the selects on first load (false → None, true → Use sound pack)', () => {
    storage = memoryStorage({
      [LEGACY_PREFS_STORAGE_KEY]: JSON.stringify({
        soundAgent: false,
        soundPermissions: true,
        soundQuestions: true,
        soundErrors: false,
        soundInterface: true,
        soundPack: 'soft',
        soundVolume: 70,
      }),
    });
    render();
    expect(soundSelect(container, 'Agent').value).toBe('none');
    expect(soundSelect(container, 'Permissions').value).toBe('pack');
    expect(soundSelect(container, 'Questions').value).toBe('pack');
    expect(soundSelect(container, 'Errors').value).toBe('none');
    expect(masterPackSelect(container).value).toBe('soft');
    expect(volumeSlider(container).value).toBe('70');
    // Interface legacy toggle survives; Agent/Errors previews are disabled.
    const interfaceSwitch = rowByTitle(container, 'Interface').querySelector<HTMLButtonElement>(
      'button[role="switch"]',
    );
    expect(interfaceSwitch?.getAttribute('aria-checked')).toBe('true');
    expect(previewButton(container, 'Agent').disabled).toBe(true);
    expect(previewButton(container, 'Errors').disabled).toBe(true);
    expect(previewButton(container, 'Permissions').disabled).toBe(false);
    // Migration wrote the v2 blob (soundByEvent) and left v1 intact.
    expect(JSON.parse(storage.data.get(PREFS_STORAGE_KEY) ?? '{}').soundByEvent).toEqual({
      agent: 'none',
      permissions: 'pack',
      questions: 'pack',
      errors: 'none',
    });
    expect(storage.data.get(LEGACY_PREFS_STORAGE_KEY)).toContain('soundAgent');
    // Permissions follows the migrated Soft master pack.
    runs.length = 0;
    click(previewButton(container, 'Permissions'));
    expect(runs[0]!.frequencies).toEqual(
      soundTones('permissions', 'soft').map((tone) => tone.frequency),
    );
  });
});
