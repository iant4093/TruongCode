// T96 — pure helpers for terminal shell + font-size preferences: curated id
// validation, font-size clamping/stepping, defensive shell-list sanitizing,
// availability-aware Default fallback and UI copy/labels.

import { describe, expect, it } from 'vitest';
import type { TerminalShellInfo } from '../contract';
import {
  DEFAULT_TERMINAL_SHELL,
  TERMINAL_FONT_SIZE_DEFAULT,
  TERMINAL_FONT_SIZE_MAX,
  TERMINAL_FONT_SIZE_MIN,
  TERMINAL_FONT_SIZE_OPTIONS,
  TERMINAL_SHELL_IDS,
  TERMINAL_SHELL_NOTE,
  clampTerminalFontSize,
  defaultShellSummary,
  effectiveTerminalShell,
  isTerminalShellId,
  normalizeTerminalFontSize,
  normalizeTerminalShell,
  sanitizeTerminalShells,
  stepTerminalFontSize,
  terminalFontSizeLabel,
  terminalShellFallbackNote,
  terminalShellOptionLabel,
  terminalShellUnavailable,
} from '../lib/terminalSettings';

function row(overrides: Partial<TerminalShellInfo> = {}): TerminalShellInfo {
  return {
    id: 'zsh',
    label: 'zsh',
    available: true,
    path: '/bin/zsh',
    ...overrides,
  };
}

describe('T96 terminal shell ids', () => {
  it('keeps a fixed curated allowlist with default first', () => {
    expect(DEFAULT_TERMINAL_SHELL).toBe('default');
    expect(TERMINAL_SHELL_IDS).toEqual([
      'default',
      'zsh',
      'bash',
      'sh',
      'pwsh',
      'powershell',
      'cmd',
    ]);
    expect(TERMINAL_SHELL_IDS[0]).toBe('default');
    // Only plain lowercase ids: no flags, separators, whitespace or commands.
    for (const id of TERMINAL_SHELL_IDS) {
      expect(id).toMatch(/^[a-z]+$/);
    }
  });

  it('normalizes unknown/invalid shell values to Default', () => {
    for (const id of TERMINAL_SHELL_IDS) {
      expect(isTerminalShellId(id)).toBe(true);
      expect(normalizeTerminalShell(id)).toBe(id);
    }
    for (const bad of ['fish', 'sh -c evil', '/bin/bash', 'ZSH', '', ' zsh', 'zsh ', 42, null, undefined, {}]) {
      expect(isTerminalShellId(bad)).toBe(false);
      expect(normalizeTerminalShell(bad)).toBe('default');
    }
  });

  it('documents that the shell choice applies to new terminal tabs only', () => {
    expect(TERMINAL_SHELL_NOTE).toBe(
      'Applies to new terminal tabs. Open terminals keep their shell.',
    );
  });
});

describe('T96 terminal font size helpers', () => {
  it('offers every integer size 11–20 with default 13', () => {
    expect(TERMINAL_FONT_SIZE_MIN).toBe(11);
    expect(TERMINAL_FONT_SIZE_MAX).toBe(20);
    expect(TERMINAL_FONT_SIZE_DEFAULT).toBe(13);
    expect(TERMINAL_FONT_SIZE_OPTIONS).toEqual([
      11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
    ]);
  });

  it('clamps numbers into range, rounds fractions and defaults non-finite input', () => {
    expect(clampTerminalFontSize(11)).toBe(11);
    expect(clampTerminalFontSize(20)).toBe(20);
    expect(clampTerminalFontSize(15)).toBe(15);
    expect(clampTerminalFontSize(5)).toBe(11);
    expect(clampTerminalFontSize(-100)).toBe(11);
    expect(clampTerminalFontSize(0)).toBe(11);
    expect(clampTerminalFontSize(21)).toBe(20);
    expect(clampTerminalFontSize(999)).toBe(20);
    expect(clampTerminalFontSize(14.4)).toBe(14);
    expect(clampTerminalFontSize(14.6)).toBe(15);
    expect(clampTerminalFontSize(Number.NaN)).toBe(13);
    expect(clampTerminalFontSize(Number.POSITIVE_INFINITY)).toBe(13);
    expect(clampTerminalFontSize(Number.NEGATIVE_INFINITY)).toBe(13);
  });

  it('normalizes persisted values: numbers clamp, anything else resets to 13', () => {
    expect(normalizeTerminalFontSize(11)).toBe(11);
    expect(normalizeTerminalFontSize(20)).toBe(20);
    expect(normalizeTerminalFontSize(99)).toBe(20);
    expect(normalizeTerminalFontSize(2)).toBe(11);
    for (const bad of ['16', null, undefined, true, {}, [], Number.NaN]) {
      expect(normalizeTerminalFontSize(bad)).toBe(13);
    }
  });

  it('steps and labels sizes without leaving 11–20', () => {
    expect(stepTerminalFontSize(13, 1)).toBe(14);
    expect(stepTerminalFontSize(13, -1)).toBe(12);
    expect(stepTerminalFontSize(11, -1)).toBe(11);
    expect(stepTerminalFontSize(20, 1)).toBe(20);
    expect(stepTerminalFontSize(20, 99)).toBe(20);
    expect(stepTerminalFontSize(11, -99)).toBe(11);
    expect(stepTerminalFontSize(13, Number.NaN)).toBe(13);
    expect(terminalFontSizeLabel(13)).toBe('13 px');
    expect(terminalFontSizeLabel(99)).toBe('20 px');
  });
});

describe('T96 terminal shell list sanitizing', () => {
  it('keeps only allowlisted, unique shells in canonical order', () => {
    const rows = sanitizeTerminalShells([
      { id: 'sh', label: 'sh', available: true, path: '/bin/sh' },
      { id: 'zsh', label: 'zsh', available: true, path: '/bin/zsh' },
      { id: 'zsh', label: 'duplicate', available: false, path: null },
      { id: 'evil', label: 'evil', available: true, path: '/tmp/evil' },
      { id: 'default', label: 'Default ($SHELL: /bin/zsh)', available: true, path: '/bin/zsh' },
      { id: 'bash', label: 'bash', available: false, path: null },
      null,
      'sh',
      { id: 7 },
    ]);
    expect(rows.map((entry) => entry.id)).toEqual(['default', 'zsh', 'bash', 'sh']);
    expect(rows.find((entry) => entry.id === 'zsh')?.label).toBe('zsh');
    expect(rows.some((entry) => entry.id === 'evil')).toBe(false);
  });

  it('sanitizes labels/paths and requires strict booleans', () => {
    const rows = sanitizeTerminalShells([
      {
        id: 'bash',
        label: 'bash\n\u001b[31mred',
        available: 'yes',
        path: ' /bin/bash\u0000 ',
      },
      { id: 'zsh', label: '', available: true, path: 42 },
      { id: 'sh', label: 'x'.repeat(400), available: 1, path: 'y'.repeat(400) },
    ]);
    const bash = rows.find((entry) => entry.id === 'bash');
    expect(bash?.available).toBe(false); // only literal `true` counts
    expect(bash?.label).toBe('bash [31mred');
    expect(bash?.path).toBe('/bin/bash');
    const zsh = rows.find((entry) => entry.id === 'zsh');
    expect(zsh?.label).toBe('zsh'); // empty label falls back to the id
    expect(zsh?.available).toBe(true);
    expect(zsh?.path).toBeNull();
    const sh = rows.find((entry) => entry.id === 'sh');
    expect(sh?.available).toBe(false);
    expect(sh?.label.length).toBeLessThanOrEqual(200);
    expect(sh?.path?.length).toBeLessThanOrEqual(300);
  });

  it('returns an empty list for malformed payloads', () => {
    expect(sanitizeTerminalShells(null)).toEqual([]);
    expect(sanitizeTerminalShells(undefined)).toEqual([]);
    expect(sanitizeTerminalShells('zsh')).toEqual([]);
    expect(sanitizeTerminalShells({})).toEqual([]);
    expect(sanitizeTerminalShells([])).toEqual([]);
  });
});

describe('T96 effective shell + Default fallback', () => {
  const shells = [
    row({ id: 'default', label: 'Default ($SHELL: /bin/zsh)', path: '/bin/zsh' }),
    row({ id: 'zsh', path: '/bin/zsh' }),
    row({ id: 'bash', available: false, path: null }),
    row({ id: 'sh', path: '/bin/sh' }),
  ];

  it('uses the chosen shell only when it is known to be available', () => {
    expect(effectiveTerminalShell('default', shells)).toBe('default');
    expect(effectiveTerminalShell('zsh', shells)).toBe('zsh');
    expect(effectiveTerminalShell('sh', shells)).toBe('sh');
    // Known-unavailable or missing from the host list → fall back to Default.
    expect(effectiveTerminalShell('bash', shells)).toBe('default');
    expect(effectiveTerminalShell('pwsh', shells)).toBe('default');
    expect(effectiveTerminalShell('zsh', [])).toBe('default');
  });

  it('falls back to Default while availability is unknown (null/undefined)', () => {
    // Before the list loads (or after a load error) new tabs still open with
    // Default rather than risking a stale/unavailable shell error.
    expect(effectiveTerminalShell('zsh', null)).toBe('default');
    expect(effectiveTerminalShell('zsh', undefined)).toBe('default');
    expect(effectiveTerminalShell('default', null)).toBe('default');
  });

  it('reports unavailable preferences and explains the Default fallback', () => {
    expect(terminalShellUnavailable('zsh', shells)).toBe(false);
    expect(terminalShellUnavailable('bash', shells)).toBe(true);
    expect(terminalShellUnavailable('pwsh', shells)).toBe(true);
    expect(terminalShellUnavailable('default', shells)).toBe(false);
    expect(terminalShellUnavailable('zsh', null)).toBe(false);
    expect(terminalShellFallbackNote('zsh', shells)).toBeNull();
    expect(terminalShellFallbackNote('bash', shells)).toBe(
      "bash isn't available here — new terminals use Default.",
    );
    expect(terminalShellFallbackNote('pwsh', shells)).toBe(
      "pwsh isn't available here — new terminals use Default.",
    );
    expect(terminalShellFallbackNote('bash', null)).toBeNull();
  });

  it('summarizes the resolved default shell for the Preferences detail line', () => {
    expect(defaultShellSummary(shells)).toBe('Default resolves to /bin/zsh.');
    expect(defaultShellSummary(null)).toBe('Default shell is unresolved.');
    expect(
      defaultShellSummary([
        row({ id: 'default', label: 'Default (not found)', available: false, path: null }),
      ]),
    ).toBe('Default shell was not found on this system.');
    expect(
      defaultShellSummary([
        row({ id: 'default', label: 'Default (sh: /usr/bin/sh)', available: true, path: null }),
      ]),
    ).toBe('Default (sh: /usr/bin/sh).');
  });

  it('labels options and marks unavailable shells explicitly', () => {
    expect(terminalShellOptionLabel(row({ id: 'zsh', label: 'zsh', available: true }))).toBe('zsh');
    expect(terminalShellOptionLabel(row({ id: 'bash', label: 'bash', available: false }))).toBe(
      'bash (not available)',
    );
    expect(
      terminalShellOptionLabel(
        row({ id: 'default', label: 'Default ($SHELL: /bin/zsh)', available: true }),
      ),
    ).toBe('Default ($SHELL: /bin/zsh)');
    expect(
      terminalShellOptionLabel(
        row({ id: 'default', label: 'Default (not found)', available: false }),
      ),
    ).toBe('Default (not found)');
  });
});
