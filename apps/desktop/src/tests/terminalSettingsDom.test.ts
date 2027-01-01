// @vitest-environment jsdom
// T96 Preferences DOM: the Terminal section under Preferences loads the
// curated shell list (loading / error + Retry), disables unavailable shells,
// explains the Default fallback for a stale preference, persists shell changes
// and provides an accessible 11–20 px font-size stepper/select with preview and
// reset. A small harness re-renders the real PreferencesPanel with state.
import { act, createElement, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { TerminalShellInfo } from '../contract';
import { PreferencesPanel } from '../components/SettingsPages';
import { DEFAULT_PREFERENCES, type UiPreferences } from '../lib/preferences';
import { initialState } from '../lib/workbench';
import { searchSettings } from '../lib/settingsSearch';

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

describe('Preferences — Terminal section (T96)', () => {
  it.each(['Win32', 'MacIntel', 'Linux x86_64'])('offers Option as Meta only on macOS (%s)', async platform => {
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue(platform);
    vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('WebView');
    const changes = render();
    await flush();
    const option = container.querySelector<HTMLButtonElement>('[role=switch][aria-label="Option as Meta"]');
    if (platform !== 'MacIntel') {
      expect(option).toBeNull();
      return;
    }
    expect(option?.getAttribute('aria-checked')).toBe('true');
    expect(container.textContent).toContain('accents and symbols');
    click(option!);
    expect(option?.getAttribute('aria-checked')).toBe('false');
    click(option!);
    expect(option?.getAttribute('aria-checked')).toBe('true');
    expect(changes.mock.calls).toEqual([[{ terminalOptionMeta: false }], [{ terminalOptionMeta: true }]]);
    const reset = render({ terminalOptionMeta: false, terminalCursorStyle: 'underline' });
    await flush();
    expect(container.querySelector('[aria-label="Option as Meta"]')?.getAttribute('aria-checked')).toBe('false');
    click(byTestId<HTMLButtonElement>('terminal-appearance-reset'));
    expect(reset).toHaveBeenCalledTimes(1);
    expect(reset.mock.calls[0][0]).not.toHaveProperty('terminalOptionMeta');
    expect(container.querySelector('[aria-label="Option as Meta"]')?.getAttribute('aria-checked')).toBe('false');
  });

  it.each(['Win32', 'MacIntel', 'Linux x86_64'])('offers Ctrl+V terminal paste only on Windows (%s)', async platform => {
    vi.spyOn(navigator, 'platform', 'get').mockReturnValue(platform);
    const changes = render();
    await flush();
    const control = container.querySelector<HTMLButtonElement>('[role=switch][aria-label="Paste with Ctrl+V"]');
    if (platform !== 'Win32') {
      expect(control).toBeNull();
      expect(container.textContent).not.toContain('quoted insert');
      return;
    }
    expect(control?.getAttribute('aria-checked')).toBe('false');
    expect(container.textContent).toContain('send Ctrl+V to the shell');
    click(control!);
    expect(control?.getAttribute('aria-checked')).toBe('true');
    click(control!);
    expect(control?.getAttribute('aria-checked')).toBe('false');
    expect(changes.mock.calls).toEqual([[{ terminalCtrlVPaste: true }], [{ terminalCtrlVPaste: false }]]);
  });

  it('renders under its own Terminal heading with the static helper copy', async () => {
    render();
    await flush();
    expect(container.textContent).toContain('Terminal');
    const card = byTestId('settings-terminal-card');
    expect(card.getAttribute('aria-label')).toBe('Terminal preferences');
    expect(card.textContent).toContain('Terminal shell');
    expect(card.textContent).toContain('Applies to new terminal tabs.');
    expect(card.textContent).toContain('Open terminals keep their shell.');
    expect(card.textContent).toContain('Terminal font size');
    // The section sits after Background shells and before Workspace.
    const text = container.textContent ?? '';
    expect(text.indexOf('Background shells')).toBeLessThan(text.indexOf('Terminal shell'));
    expect(text.indexOf('Terminal shell')).toBeLessThan(text.indexOf('Current workspace'));
  });

  it('shows a loading state, then enabled options and the resolved default shell', async () => {
    let resolveList: (rows: TerminalShellInfo[]) => void = () => undefined;
    listTerminalShellsMock.mockImplementation(
      () =>
        new Promise<TerminalShellInfo[]>((resolve) => {
          resolveList = resolve;
        }),
    );
    render();
    expect(byTestId('terminal-shells-loading').textContent).toContain('Loading shells…');
    const select = byTestId<HTMLSelectElement>('terminal-shell-select');
    expect(select.disabled).toBe(true);
    expect(select.getAttribute('aria-busy')).toBe('true');
    expect(select.textContent).toContain('Loading shells…');

    await act(async () => {
      resolveList(SHELLS);
      await Promise.resolve();
      await Promise.resolve();
    });
    await flush();
    expect(maybeTestId('terminal-shells-loading')).toBeNull();
    expect(select.disabled).toBe(false);
    expect(select.value).toBe('default');
    const options = Array.from(select.options).map((option) => ({
      value: option.value,
      label: option.textContent,
      disabled: option.disabled,
    }));
    expect(options).toEqual([
      { value: 'default', label: 'Default ($SHELL: /bin/zsh)', disabled: false },
      { value: 'zsh', label: 'zsh', disabled: false },
      { value: 'bash', label: 'bash (not available)', disabled: true },
      { value: 'sh', label: 'sh', disabled: false },
    ]);
    expect(byTestId('terminal-shell-default').textContent).toBe(
      'Default resolves to /bin/zsh.',
    );
    expect(maybeTestId('terminal-shell-fallback-note')).toBeNull();
  });

  it('persists the chosen shell and sends only curated ids', async () => {
    const onChange = render();
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-shell-select');
    choose(select, 'zsh');
    expect(onChange).toHaveBeenCalledWith({ terminalShell: 'zsh' });
    expect(byTestId<HTMLSelectElement>('terminal-shell-select').value).toBe('zsh');
    choose(select, 'sh');
    expect(onChange).toHaveBeenLastCalledWith({ terminalShell: 'sh' });
    choose(select, 'default');
    expect(onChange).toHaveBeenLastCalledWith({ terminalShell: 'default' });
    // Every option value is a curated id (no arbitrary command strings).
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      'default',
      'zsh',
      'bash',
      'sh',
    ]);
  });

  it('explains a stale unavailable preference and falls back to Default for new tabs', async () => {
    render({ terminalShell: 'bash' });
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-shell-select');
    expect(select.value).toBe('bash');
    const bashOption = Array.from(select.options).find((option) => option.value === 'bash');
    expect(bashOption?.disabled).toBe(true);
    expect(byTestId('terminal-shell-fallback-note').textContent).toBe(
      "bash isn't available here — new terminals use Default.",
    );
    // The user can still switch back to an available shell or Default.
    const onChange = render({ terminalShell: 'bash' });
    await flush();
    choose(byTestId<HTMLSelectElement>('terminal-shell-select'), 'default');
    expect(onChange).toHaveBeenCalledWith({ terminalShell: 'default' });
  });

  it('shows the fallback note for a persisted platform shell missing from the list', async () => {
    render({ terminalShell: 'pwsh' });
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-shell-select');
    expect(select.value).toBe('pwsh');
    const pwshOption = Array.from(select.options).find((option) => option.value === 'pwsh');
    expect(pwshOption?.textContent).toBe('pwsh (not available)');
    expect(pwshOption?.disabled).toBe(true);
    expect(byTestId('terminal-shell-fallback-note').textContent).toBe(
      "pwsh isn't available here — new terminals use Default.",
    );
  });

  it('shows an inline error with Retry, then recovers', async () => {
    listTerminalShellsMock.mockRejectedValueOnce(new Error('shell lookup failed'));
    render();
    await flush();
    const error = byTestId('terminal-shells-error');
    expect(error.getAttribute('role')).toBe('alert');
    expect(error.textContent).toContain('shell lookup failed');
    expect(byTestId<HTMLSelectElement>('terminal-shell-select').disabled).toBe(true);
    const retry = byTestId<HTMLButtonElement>('terminal-shells-retry');
    expect(retry.textContent).toContain('Retry');

    listTerminalShellsMock.mockResolvedValueOnce(SHELLS);
    const callsBefore = listTerminalShellsMock.mock.calls.length;
    click(retry);
    await flush();
    expect(listTerminalShellsMock.mock.calls.length).toBe(callsBefore + 1);
    expect(maybeTestId('terminal-shells-error')).toBeNull();
    expect(byTestId<HTMLSelectElement>('terminal-shell-select').disabled).toBe(false);
    expect(byTestId('terminal-shell-default').textContent).toBe(
      'Default resolves to /bin/zsh.',
    );
  });

  it('steps, selects, previews and resets the font size through the preference handler', async () => {
    const onChange = render();
    await flush();
    const decrease = byTestId<HTMLButtonElement>('terminal-font-decrease');
    const increase = byTestId<HTMLButtonElement>('terminal-font-increase');
    const select = byTestId<HTMLSelectElement>('terminal-font-select');
    const reset = byTestId<HTMLButtonElement>('terminal-font-reset');
    const preview = byTestId('terminal-font-preview');

    // Default 13 px: both step buttons work, Reset is disabled.
    expect(select.value).toBe('13');
    expect(preview.style.fontSize).toBe('13px');
    expect(reset.disabled).toBe(true);
    expect(decrease.disabled).toBe(false);
    expect(increase.disabled).toBe(false);
    expect(container.textContent).toContain('Sample size · 13 px');

    click(increase);
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 14 });
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('14');
    expect(byTestId('terminal-font-preview').style.fontSize).toBe('14px');
    expect(byTestId<HTMLButtonElement>('terminal-font-reset').disabled).toBe(false);

    click(decrease);
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 13 });
    click(decrease);
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 12 });

    choose(byTestId<HTMLSelectElement>('terminal-font-select'), '19');
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 19 });
    expect(byTestId('terminal-font-preview').style.fontSize).toBe('19px');
    expect(container.textContent).toContain('Sample size · 19 px');

    click(byTestId<HTMLButtonElement>('terminal-font-reset'));
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 13 });
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('13');
    expect(byTestId<HTMLButtonElement>('terminal-font-reset').disabled).toBe(true);
  });

  it('clamps persisted font sizes and disables the stepper at both bounds', async () => {
    render({ terminalFontSize: 99 });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('20');
    expect(byTestId<HTMLButtonElement>('terminal-font-increase').disabled).toBe(true);
    expect(byTestId<HTMLButtonElement>('terminal-font-decrease').disabled).toBe(false);
    expect(byTestId<HTMLButtonElement>('terminal-font-reset').disabled).toBe(false);
    expect(byTestId('terminal-font-preview').style.fontSize).toBe('20px');

    const onChange = render({ terminalFontSize: 2 });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('11');
    expect(byTestId<HTMLButtonElement>('terminal-font-decrease').disabled).toBe(true);
    expect(byTestId<HTMLButtonElement>('terminal-font-increase').disabled).toBe(false);
    click(byTestId<HTMLButtonElement>('terminal-font-increase'));
    expect(onChange).toHaveBeenLastCalledWith({ terminalFontSize: 12 });

    // Corrupt non-numeric values fall back to the 13 px default.
    render({ terminalFontSize: 'huge' as unknown as number });
    await flush();
    expect(byTestId<HTMLSelectElement>('terminal-font-select').value).toBe('13');
  });

  it('renders all 11–20 font options with accessible labels', async () => {
    render();
    await flush();
    const select = byTestId<HTMLSelectElement>('terminal-font-select');
    expect(select.getAttribute('aria-label')).toBe('Terminal font size');
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      '11', '12', '13', '14', '15', '16', '17', '18', '19', '20',
    ]);
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      '11 px', '12 px', '13 px', '14 px', '15 px', '16 px', '17 px', '18 px', '19 px', '20 px',
    ]);
    expect(byTestId('terminal-font-decrease').getAttribute('aria-label')).toBe(
      'Decrease terminal font size',
    );
    expect(byTestId('terminal-font-increase').getAttribute('aria-label')).toBe(
      'Increase terminal font size',
    );
    expect(byTestId('terminal-font-reset').getAttribute('aria-label')).toBe(
      'Reset terminal font size',
    );
    expect(byTestId('terminal-shell-select').getAttribute('aria-label')).toBe(
      'Terminal shell',
    );
    expect(byTestId('terminal-font-preview').getAttribute('aria-hidden')).toBe('true');
  });
});

it.each(['Win32', 'MacIntel', 'Linux x86_64'])('only offers per-shell prompt marks in Windows settings (%s)', async platform => {
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue(platform);
  const changes = render();
  await flush();
  const group = container.querySelector('[role=group][aria-label="Command marks"]');
  const results = searchSettings('pwsh prompt').flat().map(row => row.label);
  if (platform !== 'Win32') {
    expect(group).toBeNull();
    expect(results).not.toContain('Command marks');
    return;
  }
  expect(results).toContain('Command marks');
  const switches = Array.from(group!.querySelectorAll<HTMLButtonElement>('[role=switch]'));
  expect(switches.map(row => row.getAttribute('aria-label'))).toEqual([
    'PowerShell 7 command marks', 'Windows PowerShell command marks', 'Command Prompt command marks', 'Git Bash command marks', 'WSL (Bash) command marks',
  ]);
  expect(switches.map(row => row.getAttribute('aria-checked'))).toEqual(['false', 'false', 'false', 'false', 'false']);
  click(switches[0]);
  click(switches[2]);
  click(switches[1]);
  click(switches[3]);
  click(switches[4]);
  click(switches[0]);
  expect(switches.map(row => row.getAttribute('aria-checked'))).toEqual(['false', 'true', 'true', 'true', 'true']);
  expect(changes.mock.calls).toEqual([
    [{ terminalPwshMarks: true }], [{ terminalCmdMarks: true }],
    [{ terminalPowerShellMarks: true }], [{ terminalGitBashMarks: true }], [{ terminalWslMarks: true }], [{ terminalPwshMarks: false }],
  ]);
});

it('states the installed distribution requirement only when selecting an available WSL launcher', async () => {
  vi.spyOn(navigator, 'platform', 'get').mockReturnValue('Win32');
  const launcher = { id: 'wsl', label: 'WSL', available: true, path: 'C:/Windows/System32/wsl.exe' };
  listTerminalShellsMock.mockResolvedValueOnce([SHELLS[0], launcher]);
  render({ terminalShell: 'wsl' });
  await flush();
  expect(container.textContent).toContain('Requires an installed distribution and a local drive.');
  listTerminalShellsMock.mockResolvedValueOnce([SHELLS[0], { ...launcher, available: false, path: null }]);
  render({ terminalShell: 'wsl' });
  await flush();
  expect(container.textContent).not.toContain('Requires an installed distribution and a local drive.');
  expect(container.textContent).toContain("WSL isn't available here");
});
