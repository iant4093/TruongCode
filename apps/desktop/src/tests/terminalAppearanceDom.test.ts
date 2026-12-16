// @vitest-environment jsdom
// T109 Preferences DOM: the Terminal section gains an Appearance group with a
// curated font-family select (live `Aa 0123` preview using the chosen stack and
// the honest installed-fonts note), line-height select + value label, cursor
// style select and cursor-blink switch. Values persist through the preference
// handler, corrupt persisted values normalize, `system` follows the live app
// mono stack, Reset appearance resets only the T109 fields (shell + font size
// stay), and the T96 controls remain intact.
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
  { id: 'bash', label: 'bash', available: false, path: null },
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

function switchControl(): HTMLButtonElement {
  const node = byTestId('terminal-cursor-blink-control').querySelector<HTMLButtonElement>(
    'button[role="switch"]',
  );
  if (node === null) throw new Error('missing cursor blink switch');
  return node;
}

function optionValues(select: HTMLSelectElement): string[] {
  return Array.from(select.options).map((option) => option.value);
}

function optionLabels(select: HTMLSelectElement): string[] {
  return Array.from(select.options).map((option) => option.textContent ?? '');
}

describe('Preferences — Terminal Appearance (T109)', () => {
  it('renders the Appearance group inside the Terminal card with helper copy and current defaults', async () => {
    render();
    await flush();
    const card = byTestId('settings-terminal-card');
    const group = byTestId('terminal-appearance-group');
    expect(card.contains(group)).toBe(true);
    expect(group.getAttribute('role')).toBe('group');
    expect(group.getAttribute('aria-label')).toBe('Terminal appearance');
    expect(byTestId('terminal-appearance-heading').textContent).toBe('Appearance');
    expect(group.textContent).toContain('Font family');
    expect(group.textContent).toContain('Uses installed fonts; falls back to system mono.');
    expect(group.textContent).toContain('Line height');
    expect(group.textContent).toContain('Cursor style');
    expect(group.textContent).toContain('Cursor blink');

    // T109 defaults preserve the pre-T109 terminal rendering.
    const family = byTestId<HTMLSelectElement>('terminal-font-family-select');
    const height = byTestId<HTMLSelectElement>('terminal-line-height-select');
    const cursor = byTestId<HTMLSelectElement>('terminal-cursor-style-select');
    expect(family.value).toBe('system');
    expect(height.value).toBe('1.2');
    expect(cursor.value).toBe('bar');
    expect(switchControl().getAttribute('aria-checked')).toBe('true');
    expect(switchControl().getAttribute('aria-label')).toBe('Cursor blink');
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.2');

    // Live preview: `Aa 0123` in the chosen stack with current size/line height.
    const preview = byTestId('terminal-font-preview');
    expect(preview.textContent).toBe('Aa 0123');
    expect(preview.getAttribute('aria-hidden')).toBe('true');
    expect(preview.style.fontFamily).toBe(TERMINAL_FONT_STACKS.system);
    expect(preview.style.fontSize).toBe('13px');
    expect(preview.style.lineHeight).toBe('1.2');
    const summary = byTestId('terminal-appearance-summary').textContent ?? '';
    expect(summary).toContain('Sample size · 13 px');
    expect(summary).toContain('System mono');
    expect(summary).toContain('line height 1.2');
    expect(summary).toContain('Bar cursor');
    expect(summary).toContain('blink on');
    expect(byTestId('terminal-appearance-foot').textContent).toContain(
      'Resets font family, line height, cursor and color palette; shell and font size stay as set.',
    );
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(true);

    // Section order and T96 controls are preserved.
    const text = container.textContent ?? '';
    expect(text.indexOf('Terminal shell')).toBeLessThan(text.indexOf('Terminal font size'));
    expect(text.indexOf('Terminal font size')).toBeLessThan(text.indexOf('Appearance'));
    expect(text.indexOf('Appearance')).toBeLessThan(text.indexOf('Current workspace'));
    expect(maybeTestId('terminal-shell-select')).not.toBeNull();
    expect(maybeTestId('terminal-font-select')).not.toBeNull();
    expect(maybeTestId('terminal-font-reset')).not.toBeNull();
  });

  it('offers only the curated font families, previews the chosen stack and persists the id', async () => {
    const onChange = render();
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-font-family-select');
    expect(select.getAttribute('aria-label')).toBe('Terminal font family');
    expect(optionValues(select)).toEqual([
      'system',
      'sf-mono',
      'menlo',
      'monaco',
      'jetbrains-mono',
      'fira-code',
    ]);
    expect(optionLabels(select)).toEqual([
      'System mono',
      'SF Mono',
      'Menlo',
      'Monaco',
      'JetBrains Mono',
      'Fira Code',
    ]);

    choose(select, 'menlo');
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontFamily: 'menlo' });
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('menlo');
    // CSSOM serialization may drop optional quotes around `SF Mono`, so assert
    // on the family names rather than the exact stack string.
    const menloPreview = byTestId('terminal-font-preview').style.fontFamily;
    expect(menloPreview.startsWith('Menlo')).toBe(true);
    expect(menloPreview).toContain('SF Mono');
    expect(menloPreview).toContain('Consolas');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('Menlo');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(false);
    // Font family is independent of the T96 reset: font-size Reset stays disabled.
    expect(byTestId<HTMLButtonElement>('terminal-font-reset').disabled).toBe(true);

    choose(byTestId<HTMLSelectElement>('terminal-font-family-select'), 'jetbrains-mono');
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontFamily: 'jetbrains-mono' });
    const preview = byTestId('terminal-font-preview');
    expect(preview.style.fontFamily.startsWith('JetBrains Mono')).toBe(true);
    expect(preview.style.fontFamily).toContain('SF Mono');
    expect(preview.getAttribute('data-font-family')).toBe('jetbrains-mono');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('JetBrains Mono');

    // A non-curated value cannot be selected; it normalizes to `system`.
    choose(byTestId<HTMLSelectElement>('terminal-font-family-select'), 'not-a-font');
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontFamily: 'system' });
    choose(byTestId<HTMLSelectElement>('terminal-font-family-select'), 'fira-code');
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontFamily: 'fira-code' });
    expect(byTestId('terminal-appearance-summary').textContent).toContain('Fira Code');
  });

  it('steps line height through 1.0–1.6 with a value label, preview and persistence; clamps corrupt values', async () => {
    const onChange = render();
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-line-height-select');
    expect(select.getAttribute('aria-label')).toBe('Terminal line height');
    expect(optionValues(select)).toEqual(['1.0', '1.1', '1.2', '1.3', '1.4', '1.5', '1.6']);
    expect(optionLabels(select)).toEqual(['1.0', '1.1', '1.2', '1.3', '1.4', '1.5', '1.6']);
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.2');

    choose(select, '1.5');
    expect(onChange).toHaveBeenLastCalledWith({ terminalLineHeight: 1.5 });
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.5');
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.5');
    expect(byTestId('terminal-font-preview').style.lineHeight).toBe('1.5');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('line height 1.5');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(false);

    choose(byTestId<HTMLSelectElement>('terminal-line-height-select'), '1.0');
    expect(onChange).toHaveBeenLastCalledWith({ terminalLineHeight: 1.0 });
    expect(byTestId('terminal-font-preview').style.lineHeight).toBe('1');

    // Persisted out-of-range / fractional / corrupt values normalize before
    // reaching the select (so the select always shows a real option).
    render({ terminalLineHeight: 99 });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.6');
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.6');
    expect(byTestId('terminal-font-preview').style.lineHeight).toBe('1.6');

    render({ terminalLineHeight: 0.2 });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.0');
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.0');

    render({ terminalLineHeight: 1.26 });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.3');
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.3');

    render({ terminalLineHeight: 'tall' as unknown as number });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.2');
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.2');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(true);
  });

  it('persists cursor style + blink, updates the summary, and normalizes corrupt values', async () => {
    const onChange = render();
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-cursor-style-select');
    expect(select.getAttribute('aria-label')).toBe('Terminal cursor style');
    expect(optionValues(select)).toEqual(['block', 'bar', 'underline']);
    expect(optionLabels(select)).toEqual(['Block', 'Bar', 'Underline']);
    expect(select.value).toBe('bar');

    choose(select, 'block');
    expect(onChange).toHaveBeenLastCalledWith({ terminalCursorStyle: 'block' });
    expect(byTestId('terminal-appearance-summary').textContent).toContain('Block cursor');
    choose(byTestId<HTMLSelectElement>('terminal-cursor-style-select'), 'underline');
    expect(onChange).toHaveBeenLastCalledWith({ terminalCursorStyle: 'underline' });
    expect(byTestId('terminal-appearance-summary').textContent).toContain('Underline cursor');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(false);

    // Blink switch: on by default; first click turns it off and persists false.
    const blink = switchControl();
    expect(blink.getAttribute('aria-checked')).toBe('true');
    click(blink);
    expect(onChange).toHaveBeenLastCalledWith({ terminalCursorBlink: false });
    expect(switchControl().getAttribute('aria-checked')).toBe('false');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('blink off');
    click(switchControl());
    expect(onChange).toHaveBeenLastCalledWith({ terminalCursorBlink: true });
    expect(switchControl().getAttribute('aria-checked')).toBe('true');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('blink on');

    // Invalid persisted cursor style → bar; non-boolean blink → true default.
    render({
      terminalCursorStyle: 'beam' as unknown as UiPreferences['terminalCursorStyle'],
      terminalCursorBlink: 'nope' as unknown as boolean,
    });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-cursor-style-select').value).toBe('bar');
    expect(switchControl().getAttribute('aria-checked')).toBe('true');
    expect(byTestId('terminal-font-preview').style.fontFamily).toBe(TERMINAL_FONT_STACKS.system);

    render({
      terminalCursorStyle: 'underline',
      terminalCursorBlink: false,
    });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-cursor-style-select').value).toBe('underline');
    expect(switchControl().getAttribute('aria-checked')).toBe('false');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('blink off');
  });

  it('Reset appearance resets the appearance fields incl. palette and leaves shell + font size untouched', async () => {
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
    expect(byTestId<HTMLSelectElement>('terminal-shell-select').value).toBe('zsh');
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('18');
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('menlo');
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.5');
    expect(byTestId<HTMLSelectElement>('terminal-cursor-style-select').value).toBe('underline');
    expect(switchControl().getAttribute('aria-checked')).toBe('false');
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('high-contrast');
    const reset = byTestId<HTMLButtonElement>('terminal-appearance-reset');
    expect(reset.disabled).toBe(false);
    expect(reset.getAttribute('aria-label')).toBe('Reset terminal appearance');
    expect(reset.textContent).toContain('Reset appearance');

    click(reset);
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(onChange).toHaveBeenLastCalledWith({ ...TERMINAL_APPEARANCE_RESET });
    const payload = onChange.mock.calls[0][0] as Partial<UiPreferences>;
    expect(Object.keys(payload).sort()).toEqual([
      'terminalCursorBlink',
      'terminalCursorStyle',
      'terminalFontFamily',
      'terminalLineHeight',
      'terminalPalette',
    ]);
    expect(payload).not.toHaveProperty('terminalFontSize');
    expect(payload).not.toHaveProperty('terminalShell');
    expect(payload.terminalPalette).toBe('auto');

    // After the harness applies the patch, all appearance controls (incl. the
    // palette) are back to defaults and the T96 preferences round-trip unchanged.
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('system');
    expect(byTestId<HTMLSelectElement>('terminal-line-height-select').value).toBe('1.2');
    expect(byTestId<HTMLSelectElement>('terminal-cursor-style-select').value).toBe('bar');
    expect(switchControl().getAttribute('aria-checked')).toBe('true');
    expect(byTestId<HTMLSelectElement>('terminal-palette-select').value).toBe('auto');
    expect(byTestId('terminal-line-height-value').textContent).toBe('1.2');
    expect(byTestId('terminal-font-preview').style.fontFamily).toBe(TERMINAL_FONT_STACKS.system);
    expect(byTestId('terminal-font-preview').style.fontSize).toBe('18px');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('Sample size · 18 px');
    expect(byTestId<HTMLSelectElement>('terminal-shell-select').value).toBe('zsh');
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('18');
    expect(byTestId<HTMLButtonElement>('terminal-appearance-reset').disabled).toBe(true);
  });

  it('previews the unsafe persisted family as system and follows the live --font-mono for system only', async () => {
    render({ terminalFontFamily: 'Comic Sans; background:red' as unknown as UiPreferences['terminalFontFamily'] });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('system');
    expect(byTestId('terminal-font-preview').style.fontFamily).toBe(TERMINAL_FONT_STACKS.system);

    // `system` follows the app's live code-font stack (pre-T109 behaviour).
    document.documentElement.style.setProperty('--font-mono', 'Menlo, Consolas, monospace');
    render({ terminalFontFamily: 'system' });
    await flush();
    expect(byTestId('terminal-font-preview').style.fontFamily).toBe('Menlo, Consolas, monospace');
    // A curated family keeps its fixed stack and ignores --font-mono.
    render({ terminalFontFamily: 'menlo' });
    await flush();
    const curatedPreview = byTestId('terminal-font-preview').style.fontFamily;
    expect(curatedPreview.startsWith('Menlo')).toBe(true);
    expect(curatedPreview).not.toBe('Menlo, Consolas, monospace');
  });

  it('keeps the T96 shell + font-size controls working alongside the new appearance controls', async () => {
    const onChange = render();
    await flush();
    choose(byTestId<HTMLSelectElement>('terminal-shell-select'), 'zsh');
    expect(onChange).toHaveBeenLastCalledWith({ terminalShell: 'zsh' });
    click(byTestId<HTMLButtonElement>('terminal-font-increase'));
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 14 });
    expect(byTestId('terminal-font-preview').style.fontSize).toBe('14px');
    expect(byTestId('terminal-appearance-summary').textContent).toContain('Sample size · 14 px');
    // Reset font size only touches font size, not the T109 defaults.
    click(byTestId<HTMLButtonElement>('terminal-font-reset'));
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 13 });
    expect(byTestId<HTMLSelectElement>('terminal-font-family-select').value).toBe('system');
  });
});
