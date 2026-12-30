// Pure presentation helpers for the template React shell: sidebar labels,
// model options, starter prompts and view titles. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { ModelDto, SessionDto } from '../contract';
import {
  PROMPT_SUGGESTIONS,
  VIEW_TITLES,
  modelDisplayLabel,
  modelOptions,
  providerLabel,
  sessionMeta,
  toolStatusLabel,
  toolStatusTone,
  shortcutAria,
  shortcutHints,
  shortcutTitle,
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
    reasoning_variants: [
      { id: 'default', label: 'Default' },
      { id: 'low', label: 'Low' },
      { id: 'medium', label: 'Medium' },
      { id: 'high', label: 'High' },
      { id: 'xhigh', label: 'XHigh' },
      { id: 'max', label: 'Max' },
    ],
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
    reasoning_variants: [{ id: 'default', label: 'Default' }],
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
  it('offers every catalog model with friendly name + provider group', () => {
    expect(modelOptions(models, 'anthropic/claude-sonnet-4-5')).toEqual([
      ['anthropic/claude-sonnet-4-5', 'Claude Sonnet 4.5', 'Anthropic'],
      ['openai/gpt-4.1', 'GPT-4.1', 'OpenAI'],
    ]);
  });

  it('prepends an active model missing from the catalog with a friendly label', () => {
    const options = modelOptions(models, 'local/qwen3-coder');
    expect(options[0]).toEqual(['local/qwen3-coder', 'Qwen3 Coder', 'Local']);
    expect(options).toHaveLength(3);
  });

  it('retains literal IDs for missing routes whose generated names would imply free use', () => {
    for (const id of ['openrouter/free', 'google/gemma-4-31b-it:free', 'proxy/google/gemma-4-31b-it:free',
      'proxy/new-family:free']) {
      expect(modelDisplayLabel([], id)).toBe(id);
      expect(modelOptions([], id)[0].slice(0, 2)).toEqual([id, id]);
    }
    expect(modelDisplayLabel([], 'custom/free-writer')).toBe('Free Writer');
  });

  it('uses current pricing and authored releases while keeping retired rows out of free labels', () => {
    const id = 'google/gemma-4-31b-it:free';
    const offered = { ...models[0], id, provider: 'openrouter', input_cost_per_mtok: 0, output_cost_per_mtok: 0,
      pricing_unknown: false };
    expect(modelDisplayLabel([offered], id)).toBe('OpenRouter / Gemma 4 31B (free)');
    const retired = { ...offered, retired_replacement: 'new' };
    const priced = { ...offered, output_cost_per_mtok: 3 };
    const proxy = { ...offered, provider: 'proxy', pricing_unknown: true };
    for (const row of [retired, priced, proxy]) {
      expect(modelDisplayLabel([row], id)).toBe(providerLabel(row.provider) + ' / Gemma 4 31B');
    }
    const named = { ...proxy, release: { name: 'Free Thinking', released: '2026-01-02' } };
    expect(modelDisplayLabel([named], id)).toBe('Proxy / Free Thinking');
    expect(modelOptions([named], id)[0]).toEqual([id, 'Free Thinking · ' + id, 'Proxy']);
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
  it('shows only a relative timestamp for top-level sessions (no invented Build/Plan label)', () => {
    const now = 1_700_000_000_000 + 5 * 60_000;
    expect(sessionMeta(session(), now)).toBe('5m ago');
    expect(sessionMeta(session({ mode: 'plan' }), now)).toBe('5m ago');
  });

  it('labels nested child sessions as subagents', () => {
    const child = session({ parent_id: 'parent-1', mode: 'explore' });
    const now = 1_700_000_000_000 + 2 * 3_600_000;
    expect(sessionMeta(child, now)).toBe('Subagent · 2h ago');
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
      newSessionAlt: '⌘N',
      settings: '⌘,',
      projectSwitch: '⇧⌘O',
      openProject: '⌘O',
      palette: '⌘K',
      searchCommands: '⇧⌘K',
      attachFile: '⌘U',
      archiveSession: '⇧⌘S',
      toggleAutoAccept: '⇧⌘A',
      prevTab: '⌥⌘←',
      nextTab: '⌥⌘→',
      zoomIn: '⌘=',
      zoomOut: '⌘-',
      zoomReset: '⌘0',
      modelPicker: "⌘'",
      focusComposer: '⌃L',
      togglePromptMode: '⇧⌘X',
      cycleVariant: '⇧⌘D',
      cycleAgent: '⌘.',
      reverseCycleAgent: '⇧⌘.',
      parentSession: '⌥⌘↑',
      workerSessions: '⌥⌘↓',
      previousSession: '⌥↑',
      nextSession: '⌥↓',
      previousUnseen: '⌥⇧↑',
      nextUnseen: '⌥⇧↓',
      rename: '⌃R',
      find: '⌘F',
      goBack: '⌘[',
      goForward: '⌘]',
      manageMcp: '⌘;',
      manageProviders: '⇧⌘;',
      addFileSelection: '⇧⌘L',
      jumpMessage: '⇧⌘J',
      previousMessage: '⌥⌘[',
      nextMessage: '⌥⌘]',
      findNext: '⌘G',
      findPrevious: '⇧⌘G',
      quickOpen: '⌘P',
      terminal: '⌘J',
      newTerminal: '⌃⌥T',
      files: '⌘\\',
      dock: '',
      review: '⌥⌘B',
      browser: '⌃⌘B',
      closeTab: '⌘W',
      closeSessionTab: '⌥⌘W',
      reopenClosedTab: '⇧⌘T',
      toggleSidebar: '⇧⌘B',
    });
    expect(shortcutHints(false)).toEqual({
      home: 'Ctrl+B',
      search: 'Ctrl+Shift+F',
      newSession: 'Ctrl+T',
      newSessionAlt: 'Ctrl+N',
      settings: 'Ctrl+,',
      projectSwitch: 'Ctrl+Shift+O',
      openProject: 'Ctrl+O',
      palette: 'Ctrl+K',
      searchCommands: 'Ctrl+Shift+K',
      attachFile: 'Ctrl+U',
      archiveSession: 'Ctrl+Shift+S',
      toggleAutoAccept: 'Ctrl+Shift+A',
      prevTab: 'Ctrl+Alt+←',
      nextTab: 'Ctrl+Alt+→',
      zoomIn: 'Ctrl+=',
      zoomOut: 'Ctrl+-',
      zoomReset: 'Ctrl+0',
      modelPicker: "Ctrl+'",
      focusComposer: 'Ctrl+L',
      togglePromptMode: 'Ctrl+Shift+X',
      cycleVariant: 'Ctrl+Shift+D',
      cycleAgent: 'Ctrl+.',
      reverseCycleAgent: 'Ctrl+Shift+.',
      parentSession: 'Ctrl+Alt+↑',
      workerSessions: 'Ctrl+Alt+↓',
      previousSession: 'Alt+↑',
      nextSession: 'Alt+↓',
      previousUnseen: 'Alt+Shift+↑',
      nextUnseen: 'Alt+Shift+↓',
      rename: 'Ctrl+R',
      find: 'Ctrl+F',
      goBack: 'Ctrl+[',
      goForward: 'Ctrl+]',
      manageMcp: 'Ctrl+;',
      manageProviders: 'Ctrl+Shift+;',
      addFileSelection: 'Ctrl+Shift+L',
      jumpMessage: 'Ctrl+Shift+J',
      previousMessage: 'Ctrl+Alt+[',
      nextMessage: 'Ctrl+Alt+]',
      findNext: 'Ctrl+G',
      findPrevious: 'Ctrl+Shift+G',
      quickOpen: 'Ctrl+P',
      terminal: 'Ctrl+J',
      newTerminal: 'Ctrl+Alt+T',
      files: 'Ctrl+\\',
      dock: '',
      review: 'Ctrl+Shift+R',
      browser: 'Ctrl+Alt+B',
      closeTab: 'Ctrl+W',
      closeSessionTab: 'Ctrl+Alt+W',
      reopenClosedTab: 'Ctrl+Shift+T',
      toggleSidebar: 'Ctrl+Shift+B',
    });
  });
});

describe('shortcutHints with edits (T39)', () => {
  it('follows effective overrides and reports unbound actions as empty hints', () => {
    const custom = shortcutHints(true, {
      commandPalette: ['Mod+Alt+P'],
      toggleHome: [],
      toggleDock: ['Mod+Y', 'F2'],
      toggleReview: ['Mod+Shift+R'],
      openProject: ['Mod+O'],
    });
    expect(custom.palette).toBe('⌥⌘P');
    expect(custom.home).toBe('');
    expect(custom.dock).toBe('⌘Y');
    expect(shortcutAria(true, { toggleDock: ['Mod+Y', 'F2'] }).toggleDock).toBe('Meta+Y F2');
    expect(shortcutAria(false).toggleDock).toBeUndefined();
    // Review override keeps only the ⇧⌘R chord from the macOS default pair.
    expect(custom.review).toBe('⇧⌘R');
    // Project-only search keeps its own binding.
    expect(custom.openProject).toBe('⌘O');
    expect(custom.projectSwitch).toBe('⇧⌘O');
    // Untouched actions keep their platform defaults.
    expect(custom.quickOpen).toBe('⌘P');
    expect(custom.newSession).toBe('⌘T');
    expect(custom.newSessionAlt).toBe('⌘N');
    // Fixed find-bar hints never follow the editable keymap.
    expect(custom.findNext).toBe('⌘G');
    expect(custom.findPrevious).toBe('⇧⌘G');

    const win = shortcutHints(false, { commandPalette: ['Mod+Alt+P'], newSession: ['Mod+Shift+N'] });
    expect(win.palette).toBe('Ctrl+Alt+P');
    expect(win.newSession).toBe('Ctrl+Shift+N');
    expect(win.newSessionAlt).toBe('');
    expect(win.review).toBe('Ctrl+Shift+R');
  });

  it('formats tooltip titles without dangling parentheses for unbound actions', () => {
    expect(shortcutTitle('Home', '⌘B')).toBe('Home (⌘B)');
    expect(shortcutTitle('Home', '')).toBe('Home');
    expect(shortcutTitle('Show files', '  ')).toBe('Show files');
  });
});

describe('shortcutAria (T50)', () => {
  it('lists every effective chord in ARIA tokens and omits unbound actions', () => {
    const mac = shortcutAria(true);
    expect(mac.toggleHome).toBe('Meta+B');
    expect(mac.jumpMessage).toBe('Meta+Shift+J Meta+Alt+G');
    expect(mac.prevTab).toBe('Meta+Alt+ArrowLeft Control+Shift+Tab Meta+Shift+[');
    expect(mac.nextTab).toBe('Meta+Alt+ArrowRight Control+Tab Meta+Shift+]');
    expect(mac.searchSessions).toBe('Meta+Shift+F');
    expect(mac.newSession).toBe('Meta+T Meta+N');
    expect(mac.openProject).toBe('Meta+O');
    expect(mac.selectProject).toBe('Meta+Shift+O');
    expect(mac.searchCommands).toBe('Meta+Shift+K');
    expect(mac.attachFile).toBe('Meta+U');
    expect(mac.pickModel).toBe("Meta+'");
    expect(mac.commandPalette).toBe('Meta+K Meta+Shift+P');
    expect(mac.focusComposer).toBe('Control+L');
    expect(mac.archiveSession).toBe('Meta+Shift+S');
    expect(mac.toggleBrowser).toBe('Meta+Control+B');
    expect(mac.toggleReview).toBe('Meta+Alt+B Meta+Shift+R');
    expect(mac.toggleTerminal).toBe('Meta+J Control+`');
    expect(mac.closeTab).toBe('Meta+W');
    expect(mac.closeSessionTab).toBe('Meta+Alt+W');
    expect(mac.reopenClosedTab).toBe('Meta+Shift+T');
    expect(mac.toggleSidebar).toBe('Meta+Shift+B');
    expect(mac.openSettings).toBe('Meta+,');
    expect(mac.renameSession).toBe('Control+R');
    expect(mac.previousSession).toBe('Alt+ArrowUp');
    expect(mac.previousUnseen).toBe('Alt+Shift+ArrowUp');
    expect(mac.nextUnseen).toBe('Alt+Shift+ArrowDown');

    const win = shortcutAria(false);
    expect(win.toggleHome).toBe('Control+B Alt+Home');
    expect(win.jumpMessage).toBe('Control+Shift+J Control+Alt+G');
    expect(win.newSession).toBe('Control+T Control+N');
    expect(win.pickModel).toBe("Control+'");
    expect(win.commandPalette).toBe('Control+K Control+Shift+P');
    expect(win.toggleBrowser).toBe('Control+Alt+B');
    expect(win.closeSessionTab).toBe('Control+Alt+W');
    expect(win.focusComposer).toBe('Control+L');
    expect(win.toggleReview).toBe('Control+Shift+R');
    expect(win.toggleTerminal).toBe('Control+J Control+`');
    expect(win.renameSession).toBe('Control+R');
    expect(win.previousSession).toBe('Alt+ArrowUp');
    expect(win.previousUnseen).toBe('Alt+Shift+ArrowUp');
    expect(win.nextUnseen).toBe('Alt+Shift+ArrowDown');
  });

  it('follows overrides (including four chords), drops unbound entries and falls back on invalid data', () => {
    const custom = shortcutAria(true, {
      toggleHome: [],
      newSession: ['Mod+T', 'Mod+N', 'Mod+Alt+N', 'Mod+Alt+M'],
      toggleReview: ['Mod+Shift+R'],
      commandPalette: ['Mod+B'],
      pickModel: ['Mod+Alt+K'],
    });
    expect(custom.toggleHome).toBeUndefined();
    expect('toggleHome' in custom).toBe(false);
    expect(custom.newSession).toBe('Meta+T Meta+N Meta+Alt+N Meta+Alt+M');
    expect(custom.toggleReview).toBe('Meta+Shift+R');
    // Home is unbound in this map, so its old ⌘B chord is free for the palette.
    expect(custom.commandPalette).toBe('Meta+B');
    expect(custom.pickModel).toBe('Meta+Alt+K');
    // Untouched actions keep their default tokens (terminal keeps both chords).
    expect(custom.toggleTerminal).toBe('Meta+J Control+`');
    // The same palette override without unbinding Home conflicts and falls
    // back to the default token.
    expect(shortcutAria(true, { commandPalette: ['Mod+B'] }).commandPalette).toBe(
      'Meta+K Meta+Shift+P',
    );

    const win = shortcutAria(false, { toggleHome: [], toggleTerminal: ['Mod+Alt+J'] });
    expect(win.toggleHome).toBeUndefined();
    expect(win.toggleTerminal).toBe('Control+Alt+J');
  });
});

describe('providerLabel / modelDisplayLabel (T6.1)', () => {
  it('maps known provider ids to friendly labels and title-cases unknown ones', () => {
    expect(providerLabel('anthropic')).toBe('Anthropic');
    expect(providerLabel('openai')).toBe('OpenAI');
    expect(providerLabel('meta')).toBe('Meta');
    expect(providerLabel('  META ')).toBe('Meta');
    expect(providerLabel('local')).toBe('Local');
    expect(providerLabel('')).toBe('Other');
  });

  it('renders Provider / Friendly Model for the composer model button', () => {
    expect(modelDisplayLabel(models, 'anthropic/claude-sonnet-4-5')).toBe(
      'Anthropic / Claude Sonnet 4.5',
    );
    expect(modelDisplayLabel(models, 'openai/gpt-4.1')).toBe('OpenAI / GPT-4.1');
    // Unknown catalog entries still get a friendly label, never a blank trigger.
    expect(modelDisplayLabel(models, 'local/qwen3-coder')).toBe('Qwen3 Coder');
  });

  it('shows Meta / Muse Ember 1.1 for the Muse catalog model', () => {
    const muse: ModelDto = {
      ...models[0]!,
      id: 'muse-ember-1.1',
      provider: 'meta',
      supports_thinking: false,
      supports_caching: false,
    };
    expect(modelDisplayLabel([...models, muse], 'muse-ember-1.1')).toBe('Meta / Muse Ember 1.1');
  });
});
