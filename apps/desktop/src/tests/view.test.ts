// Pure presentation helpers for the template React shell: sidebar labels,
// model options, starter prompts and view titles. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { ModelDto, SessionDto } from '../contract';
import {
  PROMPT_SUGGESTIONS,
  VIEW_TITLES,
  modelOptions,
  sessionMeta,
  toolStatusLabel,
  toolStatusTone,
  shortcutHints,
  viewTitle,
  workspaceBasename,
} from '../lib/view';

const models: ModelDto[] = [
  {
    id: 'anthropic/claude-sonnet-4-5',
    provider: 'anthropic',
    context_window: 200_000,
    max_output: 16_384,
    supports_thinking: true,
    supports_caching: true,
    input_cost_per_mtok: 3,
    output_cost_per_mtok: 15,
  },
  {
    id: 'openai/gpt-4.1',
    provider: 'openai',
    context_window: 1_000_000,
    max_output: 32_768,
    supports_thinking: false,
    supports_caching: false,
    input_cost_per_mtok: 2,
    output_cost_per_mtok: 8,
  },
];

function session(overrides: Partial<SessionDto> = {}): SessionDto {
  return {
    id: 'session-1',
    parent_id: null,
    title: 'Harden the snapshot restore path',
    mode: 'build',
    model_id: 'anthropic/claude-sonnet-4-5',
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_000,
    ...overrides,
  };
}

describe('workspaceBasename', () => {
  it('returns the final path segment for POSIX paths', () => {
    expect(workspaceBasename('/Users/ian/projects/truongcode')).toBe('truongcode');
  });

  it('ignores trailing separators', () => {
    expect(workspaceBasename('/Users/ian/projects/truongcode/')).toBe('truongcode');
  });

  it('handles Windows paths', () => {
    expect(workspaceBasename('C:\\Users\\ian\\truongcode')).toBe('truongcode');
    expect(workspaceBasename('C:\\Users\\ian\\truongcode\\')).toBe('truongcode');
  });

  it('keeps filesystem roots intact', () => {
    expect(workspaceBasename('/')).toBe('/');
    expect(workspaceBasename('C:\\')).toBe('C:\\');
  });

  it('falls back to a friendly label for empty input', () => {
    expect(workspaceBasename('')).toBe('No workspace');
    expect(workspaceBasename('   ')).toBe('No workspace');
    expect(workspaceBasename(null)).toBe('No workspace');
    expect(workspaceBasename(undefined)).toBe('No workspace');
  });
});

describe('view titles', () => {
  it('maps the two shell views to their header titles', () => {
    expect(viewTitle('home')).toBe('Home');
    expect(viewTitle('search')).toBe('Search sessions');
    expect(viewTitle('workbench')).toBe('Workbench');
    expect(viewTitle('settings')).toBe('Settings');
    expect(VIEW_TITLES).toEqual({
      home: 'Home',
      search: 'Search sessions',
      workbench: 'Workbench',
      settings: 'Settings',
    });
  });
});

describe('modelOptions', () => {
  it('offers every catalog model with its friendly display name as the label', () => {
    expect(modelOptions(models, 'anthropic/claude-sonnet-4-5')).toEqual([
      ['anthropic/claude-sonnet-4-5', 'Claude Sonnet 4.5'],
      ['openai/gpt-4.1', 'GPT-4.1'],
    ]);
  });

  it('prepends an active model missing from the catalog with a friendly label', () => {
    const options = modelOptions(models, 'local/qwen3-coder');
    expect(options[0]).toEqual(['local/qwen3-coder', 'Qwen3 Coder']);
    expect(options).toHaveLength(3);
  });

  it('keeps raw ids as option values so model switching still sends catalog ids', () => {
    const options = modelOptions(models, 'anthropic/claude-sonnet-4-5');
    expect(options.map(([id]) => id)).toEqual([
      'anthropic/claude-sonnet-4-5',
      'openai/gpt-4.1',
    ]);
  });

  it('does not duplicate an empty active id', () => {
    expect(modelOptions([], '')).toEqual([]);
  });
});

describe('sessionMeta', () => {
  it('combines the mode with a relative timestamp', () => {
    const now = 1_700_000_000_000 + 5 * 60_000;
    expect(sessionMeta(session(), now)).toBe('Build · 5m ago');
  });

  it('labels nested child sessions as subagents', () => {
    const child = session({ parent_id: 'parent-1', mode: 'explore' });
    const now = 1_700_000_000_000 + 2 * 3_600_000;
    expect(sessionMeta(child, now)).toBe('Subagent · 2h ago');
  });

  it('shows plan mode for read-only threads', () => {
    const plan = session({ mode: 'plan' });
    expect(sessionMeta(plan, 1_700_000_000_000 + 30_000)).toBe('Plan · just now');
  });
});

describe('prompt suggestions', () => {
  it('offers four unique starter prompts', () => {
    expect(PROMPT_SUGGESTIONS).toHaveLength(4);
    const ids = new Set(PROMPT_SUGGESTIONS.map((suggestion) => suggestion.id));
    const labels = new Set(PROMPT_SUGGESTIONS.map((suggestion) => suggestion.label));
    expect(ids.size).toBe(4);
    expect(labels.size).toBe(4);
  });

  it('gives each suggestion a title, short description and sendable prompt', () => {
    for (const suggestion of PROMPT_SUGGESTIONS) {
      expect(suggestion.label.trim().length).toBeGreaterThan(0);
      expect(suggestion.description.trim().length).toBeGreaterThan(0);
      expect(suggestion.prompt.trim().length).toBeGreaterThan(20);
      expect(suggestion.prompt).not.toBe(suggestion.label);
    }
  });

  it('keeps the starter prompts framed as requests, not shell commands', () => {
    for (const suggestion of PROMPT_SUGGESTIONS) {
      expect(suggestion.prompt.endsWith('.')).toBe(true);
      expect(suggestion.prompt).not.toMatch(/^\s*[$>]/);
    }
  });
});

describe('tool status presentation', () => {
  it('uses readable labels for each tool status', () => {
    expect(toolStatusLabel('running')).toBe('Running');
    expect(toolStatusLabel('completed')).toBe('Completed');
    expect(toolStatusLabel('error')).toBe('Failed');
  });

  it('maps statuses onto the quiet semantic badge tones', () => {
    expect(toolStatusTone('running')).toBe('info');
    expect(toolStatusTone('completed')).toBe('ok');
    expect(toolStatusTone('error')).toBe('danger');
  });
});

describe('shortcutHints', () => {
  it('uses compact macOS glyphs on mac and Ctrl chords elsewhere', () => {
    expect(shortcutHints(true)).toEqual({
      home: '⌘B',
      search: '⇧⌘F',
      newSession: '⌘T',
      settings: '⌘,',
      projectSwitch: '⇧⌘O',
      openProject: '⌘O',
      palette: '⌘K',
      paletteAlt: '⇧⌘P',
      previousSession: '⌥↑',
      nextSession: '⌥↓',
      rename: '⌃R',
    });
    expect(shortcutHints(false)).toEqual({
      home: 'Ctrl+B',
      search: 'Ctrl+Shift+F',
      newSession: 'Ctrl+T',
      settings: 'Ctrl+,',
      projectSwitch: 'Ctrl+Shift+O',
      openProject: 'Ctrl+O',
      palette: 'Ctrl+K',
      paletteAlt: 'Ctrl+Shift+P',
      previousSession: 'Alt+↑',
      nextSession: 'Alt+↓',
      rename: 'Ctrl+R',
    });
  });
});
