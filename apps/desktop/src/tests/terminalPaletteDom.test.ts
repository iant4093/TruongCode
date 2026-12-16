// @vitest-environment jsdom
// T114 Preferences DOM: Preferences → Terminal gains a Colors group with a
// curated palette select (Follow app / Dark / Light / High contrast), an
// honest helper note and a live `Aa` + ANSI swatch preview whose colors follow
// the palette that will actually be rendered (auto → resolved app scheme +
// theme preset; explicit palettes stay pinned). Values persist through the
// shared preference handler, corrupt persisted values normalize to `auto`,
// Reset appearance includes the palette while shell/font size stay untouched,
// and the T96/T109 controls keep working.
import { act, createElement, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TerminalShellInfo } from '../contract';
import { PreferencesPanel } from '../components/SettingsPages';
import { DEFAULT_PREFERENCES, type UiPreferences } from '../lib/preferences';
import {
  TERMINAL_APPEARANCE_RESET,
  TERMINAL_FONT_STACKS,
} from '../lib/terminalAppearance';
import {
  HIGH_CONTRAST_TERMINAL_THEME,
  TERMINAL_PALETTE_DEFINITIONS,
  terminalPaletteTheme,
} from '../lib/terminalPalette';
import { initialState } from '../lib/workbench';

const { listTerminalShellsMock } = vi.hoisted(() => ({
  listTerminalShellsMock: vi.fn(),
}));

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return {
    ...actual,
    listTerminalShells: (...args: unknown[]) => listTerminalShellsMock(...args),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SHELLS: TerminalShellInfo[] = [
  { id: 'default', label: 'Default ($SHELL: /bin/zsh)', available: true, path: '/bin/zsh' },
  { id: 'zsh', label: 'zsh', available: true, path: '/bin/zsh' },
  { id: 'sh', label: 'sh', available: true, path: '/bin/sh' },
];

let container: HTMLDivElement;
let root: Root;
let renderKey = 0;

beforeEach(() => {
  listTerminalShellsMock.mockReset();
  listTerminalShellsMock.mockResolvedValue(SHELLS);
  renderKey = 0;
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  delete document.documentElement.dataset.resolvedScheme;
  delete document.documentElement.dataset.themePreset;
  document.documentElement.style.removeProperty('--font-mono');
  vi.restoreAllMocks();
});

async function flush(times = 5): Promise<void> {
  await act(async () => {
    for (let index = 0; index < times; index += 1) {
      await Promise.resolve();
    }
  });
}

function Harness({
  initial,
  onChange,
}: {
  initial: Partial<UiPreferences>;
  onChange: (patch: Partial<UiPreferences>) => void;
}) {
  const [prefs, setPrefs] = useState<UiPreferences>({ ...DEFAULT_PREFERENCES, ...initial });
  return createElement(PreferencesPanel, {
    phase: 'ready',
    board: initialState(),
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

function render(initial: Partial<UiPreferences> = {}, onChange = vi.fn()) {
  renderKey += 1;
  act(() => {
    root.render(createElement(Harness, { key: renderKey, initial, onChange }));
  });
  return onChange;
}

function byTestId<T extends HTMLElement = HTMLElement>(id: string): T {
  const node = container.querySelector<T>(`[data-testid="${id}"]`);
  if (node === null) throw new Error(`missing test id: ${id}`);
  return node;
}

function maybeTestId<T extends HTMLElement = HTMLElement>(id: string): T | null {
  return container.querySelector<T>(`[data-testid="${id}"]`);
}

function choose(select: HTMLSelectElement, value: string): void {
  act(() => {
    select.value = value;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  });
}

function click(button: HTMLButtonElement): void {
  act(() => {
    button.click();
  });
}

function optionValues(select: HTMLSelectElement): string[] {
  return Array.from(select.options).map((option) => option.value);
}

function optionLabels(select: HTMLSelectElement): string[] {
  return Array.from(select.options).map((option) => option.textContent ?? '');
}

function preview(): HTMLElement {
  return byTestId('terminal-palette-preview');
}

function previewBackground(): string {
  return preview().style.getPropertyValue('--palette-bg');
}

function previewForeground(): string {
  return preview().style.getPropertyValue('--palette-fg');
}

function swatchColors(): string[] {
  return Array.from(
    container.querySelectorAll<HTMLElement>('[data-testid="terminal-palette-swatch"]'),
  ).map((node) => node.getAttribute('data-color') ?? '');
}

function summary(): string {
  return byTestId('terminal-palette-summary').textContent ?? '';
}

describe('Preferences — Terminal Colors (T114)', () => {
  it('renders the Colors group inside the Terminal card with curated options, helper copy and Follow app default', async () => {
    render();
    await flush();
    const card = byTestId('settings-terminal-card');
    const group = byTestId('terminal-colors-group');
    expect(card.contains(group)).toBe(true);
    expect(group.getAttribute('role')).toBe('group');
    expect(group.getAttribute('aria-label')).toBe('Terminal colors');
    expect(byTestId('terminal-colors-heading').textContent).toBe('Colors');
    expect(group.textContent).toContain('Color palette');
    expect(group.textContent).toContain(
      'Follow app matches the active app scheme and theme preset.',
    );
    expect(group.textContent).toContain('contrast-checked');

    const select = byTestId<HTMLSelectElement>('terminal-palette-select');
    expect(select.getAttribute('aria-label')).toBe('Terminal color palette');
    expect(optionValues(select)).toEqual(['auto', 'dark', 'light', 'high-contrast']);
    expect(optionLabels(select)).toEqual(['Follow app', 'Dark', 'Light', 'High contrast']);
    expect(select.value).toBe('auto');

    // Live preview: `Aa` + 8 real ANSI dots on the resolved (dark) canvas.
    const node = preview();
    expect(node.getAttribute('aria-hidden')).toBe('true');
    expect(node.getAttribute('data-palette')).toBe('auto');
    expect(node.textContent).toContain('Aa');
    expect(previewBackground()).toBe('#0d0d0d');
    expect(previewForeground()).toBe('#e8e8e8');
    expect(swatchColors()).toEqual([...TERMINAL_PALETTE_DEFINITIONS.dark.swatches]);
    expect(swatchColors()).toHaveLength(8);
    for (const color of swatchColors()) expect(color).toMatch(/^#[0-9a-f]{6}$/i);
    expect(summary()).toBe('Follow app · currently TruongCode Dark');
    expect(byTestId('terminal-palette-summary').getAttribute('aria-live')).toBe('polite');

    // Section order: Appearance → Colors → font preview → current workspace.
    const text = container.textContent ?? '';
    expect(text.indexOf('Appearance')).toBeLessThan(text.indexOf('Colors'));
    expect(text.indexOf('Colors')).toBeLessThan(text.indexOf('Current workspace'));
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(true);
  });

  it('persists the palette, updates preview + summary live, and normalizes non-curated values', async () => {
    const onChange = render();
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-palette-select');

    choose(select, 'high-contrast');
    expect(onChange).toHaveBeenLastCalledWith({ terminalPalette: 'high-contrast' });
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('high-contrast');
    expect(preview().getAttribute('data-palette')).toBe('high-contrast');
    expect(previewBackground()).toBe(HIGH_CONTRAST_TERMINAL_THEME.background);
    expect(previewForeground()).toBe(HIGH_CONTRAST_TERMINAL_THEME.foreground);
    expect(swatchColors()).toEqual([...TERMINAL_PALETTE_DEFINITIONS['high-contrast'].swatches]);
    expect(summary()).toBe('High contrast · pinned');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(false);
    // Preview is decorative, but the summary conveys the choice in text.
    expect(preview().getAttribute('aria-hidden')).toBe('true');

    choose(byTestId<HTMLSelectElement>('terminal-palette-select'), 'light');
    expect(onChange).toHaveBeenLastCalledWith({ terminalPalette: 'light' });
    expect(previewBackground()).toBe('#fbfaf7');
    expect(previewForeground()).toBe('#22211d');
    expect(swatchColors()).toEqual([...TERMINAL_PALETTE_DEFINITIONS.light.swatches]);
    expect(summary()).toBe('TruongCode Light · pinned');

    choose(byTestId<HTMLSelectElement>('terminal-palette-select'), 'dark');
    expect(onChange).toHaveBeenLastCalledWith({ terminalPalette: 'dark' });
    expect(previewBackground()).toBe('#0d0d0d');
    expect(previewForeground()).toBe('#e8e8e8');
    expect(summary()).toBe('TruongCode Dark · pinned');

    // A non-curated value cannot be persisted; it normalizes to Follow app.
    choose(byTestId<HTMLSelectElement>('terminal-palette-select'), 'neon');
    expect(onChange).toHaveBeenLastCalledWith({ terminalPalette: 'auto' });
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('auto');
    expect(preview().getAttribute('data-palette')).toBe('auto');
    expect(summary()).toBe('Follow app · currently TruongCode Dark');
    // Palette changes never touch the T109 font/cursor controls.
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('system');
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.2');
    expect(onChange).toHaveBeenCalledTimes(4);
  });

  it('auto preview follows the resolved app scheme + theme preset while explicit palettes stay pinned', async () => {
    // Light app scheme + auto → Daylight preview.
    document.documentElement.dataset.resolvedScheme = 'light';
    render();
    await flush();
    expect(previewBackground()).toBe('#fbfaf7');
    expect(previewForeground()).toBe('#22211d');
    expect(swatchColors()).toEqual([...TERMINAL_PALETTE_DEFINITIONS.light.swatches]);
    expect(summary()).toBe('Follow app · currently TruongCode Light');

    // Light app scheme + explicit Dark → the pinned dark palette still previews
    // dark (this is what the terminal will render).
    render({ terminalPalette: 'dark' });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('dark');
    expect(preview().getAttribute('data-palette')).toBe('dark');
    expect(previewBackground()).toBe('#0d0d0d');
    expect(previewForeground()).toBe('#e8e8e8');
    expect(swatchColors()).toEqual([...TERMINAL_PALETTE_DEFINITIONS.dark.swatches]);
    expect(summary()).toBe('TruongCode Dark · pinned');

    // High contrast previews black/white on a light app scheme too.
    render({ terminalPalette: 'high-contrast' });
    await flush();
    expect(previewBackground()).toBe('#000000');
    expect(previewForeground()).toBe('#ffffff');
    expect(summary()).toBe('High contrast · pinned');

    // Dark app + Midnight preset + auto → preview matches the actual terminal
    // theme for that preset (T40 behavior preserved), while the ANSI swatches
    // stay the dark palette's.
    delete document.documentElement.dataset.resolvedScheme;
    document.documentElement.dataset.themePreset = 'midnight';
    render();
    await flush();
    const midnight = terminalPaletteTheme('auto', 'dark', 'midnight');
    expect(preview().getAttribute('data-palette')).toBe('auto');
    expect(previewBackground()).toBe(midnight.background);
    expect(previewBackground()).toBe('#080d17');
    expect(previewForeground()).toBe(midnight.foreground);
    expect(summary()).toBe('Follow app · currently TruongCode Dark');

    // Explicit Dark ignores the Midnight preset (fixed TruongCode Dark).
    render({ terminalPalette: 'dark' });
    await flush();
    expect(previewBackground()).toBe('#0d0d0d');
    expect(summary()).toBe('TruongCode Dark · pinned');
  });

  it('normalizes corrupt persisted palettes to Follow app and treats them as the reset default', async () => {
    render({ terminalPalette: 'neon' as unknown as UiPreferences['terminalPalette'] });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('auto');
    expect(preview().getAttribute('data-palette')).toBe('auto');
    expect(summary()).toBe('Follow app · currently TruongCode Dark');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(true);

    render({ terminalPalette: 'high-contrast' });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('high-contrast');
    expect(summary()).toBe('High contrast · pinned');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(false);
  });

  it('Reset appearance resets the palette to Follow app and keeps shell + font size + font controls intact', async () => {
    const onChange = render({
      terminalShell: 'zsh',
      terminalFontSize: 18,
      terminalFontFamily: 'menlo',
      terminalLineHeight: 1.5,
      terminalCursorStyle: 'underline',
      terminalCursorBlink: false,
      terminalPalette: 'high-contrast',
    });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('high-contrast');
    expect(summary()).toBe('High contrast · pinned');
    const reset = byTestId<HTMLButtonElement>('terminal-appearance-reset');
    expect(reset.disabled).toBe(false);

    click(reset);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({ ...TERMINAL_APPEARANCE_RESET });
    const payload = onChange.mock.calls[0][0] as Partial<UiPreferences>;
    expect(payload.terminalPalette).toBe('auto');
    expect(payload).not.toHaveProperty('terminalFontSize');
    expect(payload).not.toHaveProperty('terminalShell');

    // After the harness applies the patch: palette + T109 controls are back to
    // defaults; shell, font size and the T96 preview are untouched.
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('auto');
    expect(previewBackground()).toBe('#0d0d0d');
    expect(summary()).toBe('Follow app · currently TruongCode Dark');
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('system');
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.2');
    expect(byTestId<HTMLSelectElement>('terminal-cursor-style-select').value).toBe('bar');
    expect(byTestId<HTMLSelectElement>('terminal-shell-select').value).toBe('zsh');
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('18');
    expect(byTestId('terminal-font-preview').textContent).toBe('Aa 0123');
    expect(byTestId('terminal-font-preview').style.fontFamily).toBe(TERMINAL_FONT_STACKS.system);
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(true);
  });

  it('keeps the T96/T109 controls working alongside the new Colors group', async () => {
    const onChange = render();
    await flush();
    // T96 + T109 controls are still present and labelled.
    expect(maybeTestId('terminal-shell-select')).not.toBeNull();
    expect(maybeTestId('terminal-font-select')).not.toBeNull();
    expect(maybeTestId('terminal-font-family-select')).not.toBeNull();
    expect(maybeTestId('terminal-line-height-select')).not.toBeNull();
    expect(maybeTestId('terminal-cursor-style-select')).not.toBeNull();
    expect(maybeTestId('terminal-cursor-blink-control')).not.toBeNull();
    expect(maybeTestId('terminal-colors-group')).not.toBeNull();

    choose(byTestId<HTMLSelectElement>('terminal-shell-select'), 'zsh');
    expect(onChange).toHaveBeenLastCalledWith({ terminalShell: 'zsh' });
    click(byTestId<HTMLButtonElement>('terminal-font-increase'));
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 14 });
    choose(byTestId<HTMLSelectElement>('terminal-font-family-select'), 'menlo');
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontFamily: 'menlo' });
    choose(byTestId<HTMLSelectElement>('terminal-palette-select'), 'light');
    expect(onChange).toHaveBeenLastCalledWith({ terminalPalette: 'light' });
    // The T96 font preview is unchanged by the palette choice.
    expect(byTestId('terminal-font-preview').textContent).toBe('Aa 0123');
    expect(byTestId('terminal-font-preview').style.fontFamily.startsWith('Menlo')).toBe(true);
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('menlo');
  });
});
