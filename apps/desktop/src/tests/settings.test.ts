// Pure Settings depth helpers (T6.3): tabs, seven-permission metadata,
// Allow/Ask/Deny hints, pattern-rule notes, MCP transport labels and the
// read-only keyboard-shortcuts reference. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import {
  PERMISSION_ACTION_META,
  PERMISSION_EFFECT_META,
  SETTINGS_TABS,
  mcpServerMeta,
  mcpTransportLabel,
  permissionEffectLabel,
  permissionEffectMeta,
  permissionLabel,
  permissionMeta,
  permissionPatternNote,
  shortcutGroups,
} from '../lib/settings';

describe('settings tabs', () => {
  it('lists General, Permissions, MCP servers and Keyboard shortcuts in order', () => {
    expect(SETTINGS_TABS.map((tab) => tab.id)).toEqual([
      'general',
      'permissions',
      'mcp',
      'shortcuts',
    ]);
    expect(SETTINGS_TABS.map((tab) => tab.label)).toEqual([
      'General',
      'Permissions',
      'MCP servers',
      'Keyboard shortcuts',
    ]);
  });
});

describe('permission metadata', () => {
  it('covers the seven canonical actions with labels and one-line descriptions', () => {
    expect(PERMISSION_ACTION_META.map((entry) => entry.action)).toEqual([
      'read',
      'edit',
      'glob',
      'grep',
      'shell',
      'webfetch',
      'subagent',
    ]);
    for (const entry of PERMISSION_ACTION_META) {
      expect(entry.label.trim().length).toBeGreaterThan(0);
      expect(entry.description.trim().length).toBeGreaterThan(0);
    }
    expect(permissionLabel('edit')).toBe('Edit files');
    expect(permissionLabel('shell')).toBe('Shell commands');
    expect(permissionLabel('mystery')).toBe('Mystery');
    expect(permissionMeta('read').description).toContain('workspace');
  });

  it('maps Allow / Ask / Deny to labels and semantic hints', () => {
    expect(PERMISSION_EFFECT_META.map((entry) => entry.effect)).toEqual(['allow', 'ask', 'deny']);
    expect(PERMISSION_EFFECT_META.map((entry) => entry.label)).toEqual(['Allow', 'Ask', 'Deny']);
    expect(permissionEffectMeta('allow').hint).toBe('Runs silently');
    expect(permissionEffectMeta('ask').hint).toBe('Prompts first');
    expect(permissionEffectMeta('deny').hint).toBe('Blocks the action');
    expect(permissionEffectLabel('allow')).toBe('Allow');
    expect(permissionEffectLabel('deny')).toBe('Deny');
    // Unknown effects fall back to the engine default label (Ask), never blank.
    expect(permissionEffectMeta('weird').effect).toBe('ask');
    expect(permissionEffectLabel('weird')).toBe('Ask');
  });

  it('warns only when pattern rules will be replaced, with a singular/plural count', () => {
    expect(permissionPatternNote({ has_pattern_rules: false, pattern_count: 0 })).toBeNull();
    expect(permissionPatternNote({ has_pattern_rules: true, pattern_count: 1 })).toBe(
      'Replaces 1 pattern rule for this action with one rule.',
    );
    expect(permissionPatternNote({ has_pattern_rules: true, pattern_count: 3 })).toBe(
      'Replaces 3 pattern rules for this action with one rule.',
    );
  });
});

describe('MCP display helpers', () => {
  it('labels stdio and HTTP transports and enabled state', () => {
    expect(mcpTransportLabel('stdio')).toBe('stdio');
    expect(mcpTransportLabel('http')).toBe('HTTP');
    expect(mcpServerMeta({ transport: 'stdio', enabled: true })).toBe('stdio · Enabled');
    expect(mcpServerMeta({ transport: 'http', enabled: false })).toBe('HTTP · Disabled');
  });
});

describe('keyboard shortcuts reference', () => {
  it('groups real shortcuts into General, Sessions, Composer and Models', () => {
    const groups = shortcutGroups(true);
    expect(groups.map((group) => group.title)).toEqual([
      'General',
      'Sessions',
      'Composer',
      'Models',
    ]);
    const all = groups.flatMap((group) => group.rows);
    const keys = all.flatMap((row) => row.keys);
    for (const expected of ['⌘K', '⇧⌘F', '⌘B', '⌘,', '⌘T', '⌘N', '⌥↑', '⌥↓', '⌃R', 'Enter', '⌘Enter', '/model']) {
      expect(keys, expected).toContain(expected);
    }
    // Real palette alternate and project-switcher chords.
    expect(keys).toContain('⇧⌘P');
    expect(keys).toContain('⌘O');
    expect(keys).toContain('⇧⌘O');
    // Nothing fabricated: no archive, terminal toggle or attach shortcut.
    expect(keys.some((key) => /⌘U|⌘J|⌘`/.test(key))).toBe(false);
    expect(all.some((row) => /terminal|archive/i.test(row.description))).toBe(false);
    for (const row of all) {
      expect(row.description.trim().length).toBeGreaterThan(0);
      expect(row.keys.length).toBeGreaterThan(0);
    }
    expect(groups.find((group) => group.id === 'models')?.note).toContain('no dedicated variant shortcut');
  });

  it('uses Ctrl/Alt chords and Windows-style labels when not on macOS', () => {
    const groups = shortcutGroups(false);
    const keys = groups.flatMap((group) => group.rows).flatMap((row) => row.keys);
    for (const expected of ['Ctrl+K', 'Ctrl+Shift+P', 'Ctrl+Shift+F', 'Ctrl+B', 'Ctrl+,', 'Ctrl+T', 'Ctrl+N', 'Alt+↑', 'Alt+↓', 'Ctrl+R', 'Ctrl+Enter']) {
      expect(keys, expected).toContain(expected);
    }
    expect(keys.some((key) => /[⌘⇧⌥⌃]/.test(key))).toBe(false);
    expect(groups.find((group) => group.id === 'composer')?.rows.some((row) => row.keys.includes('Shift+Enter'))).toBe(true);
  });
});
