// Pure composer popup logic: `/` command detection + filtering, `@` workspace
// file mentions, fuzzy ranking, draft insertion and the desktop command list.
import { describe, expect, it } from 'vitest';
import type { ComposerCommand, ComposerMenu } from '../contract';
import {
  COMPOSER_PLACEHOLDER,
  COMPOSER_QUEUE_PLACEHOLDER,
  INIT_PROMPT,
  MAX_COMPOSER_ITEMS,
  MAX_SLASH_ITEMS,
  REVIEW_PROMPT,
  applyMention,
  applySlash,
  buildDesktopCommands,
  commandPrefill,
  detectComposerTrigger,
  filterCommands,
  filterWorkspaceFiles,
  mentionQuery,
  slashQuery,
  subsequenceMatch,
} from '../lib/composer';

function command(
  name: string,
  description: string,
  overrides: Partial<ComposerCommand> = {},
): ComposerCommand {
  return {
    name,
    description,
    hint: null,
    template: null,
    builtin: true,
    ...overrides,
  };
}

const FILES = [
  'README.md',
  'crates/tui/src/tui.rs',
  'crates/tui/src/main.rs',
  'src/main.rs',
  'docs/guide.md',
  'package.json',
  'src/app.tsx',
  'styles/theme.css',
  'vite.config.ts',
  'public/logo.svg',
  'tests/a.test.ts',
];

describe('slash command trigger', () => {
  it('opens for a draft that starts with a single slash token', () => {
    expect(slashQuery('/')).toBe('');
    expect(slashQuery('/pl')).toBe('pl');
    expect(slashQuery('/plan')).toBe('plan');
    expect(slashQuery('/compact')).toBe('compact');
  });

  it('stays closed once whitespace follows the slash token or the slash is not at the start', () => {
    expect(slashQuery('/plan ')).toBeNull();
    expect(slashQuery('/plan mode')).toBeNull();
    expect(slashQuery('/plan\nmore')).toBeNull();
    expect(slashQuery('hello /plan')).toBeNull();
    expect(slashQuery('  /plan')).toBeNull();
    expect(slashQuery('')).toBeNull();
    expect(slashQuery('plan')).toBeNull();
  });

  it('detects the whole draft as the slash trigger even when the caret is mid-token', () => {
    expect(detectComposerTrigger('/pl', 1)).toEqual({
      kind: 'slash',
      query: 'pl',
      start: 0,
      end: 3,
    });
    expect(detectComposerTrigger('/', 0)).toEqual({
      kind: 'slash',
      query: '',
      start: 0,
      end: 1,
    });
  });
});

describe('@ mention trigger', () => {
  it('finds an @ token at the start of the draft or after whitespace', () => {
    expect(mentionQuery('@', 1)).toEqual({ query: '', start: 0, end: 1 });
    expect(mentionQuery('@src', 4)).toEqual({ query: 'src', start: 0, end: 4 });
    expect(mentionQuery('look @src', 9)).toEqual({ query: 'src', start: 5, end: 9 });
    expect(mentionQuery('look @src/main.rs', 17)).toEqual({
      query: 'src/main.rs',
      start: 5,
      end: 17,
    });
    expect(mentionQuery('line one\n@src', 13)).toEqual({ query: 'src', start: 9, end: 13 });
    expect(mentionQuery('@foo @bar', 9)).toEqual({ query: 'bar', start: 5, end: 9 });
    expect(mentionQuery('look @', 6)).toEqual({ query: '', start: 5, end: 6 });
  });

  it('uses the caret: text after the caret does not close the token', () => {
    expect(mentionQuery('@src tail', 4)).toEqual({ query: 'src', start: 0, end: 4 });
    expect(mentionQuery('look @s now', 7)).toEqual({ query: 's', start: 5, end: 7 });
    expect(mentionQuery('@src', 99)).toEqual({ query: 'src', start: 0, end: 4 });
    expect(mentionQuery('@src', -3)).toBeNull();
  });

  it('ignores emails and tokens ended by whitespace', () => {
    expect(mentionQuery('email@example.com', 17)).toBeNull();
    expect(mentionQuery('@foo ', 5)).toBeNull();
    expect(mentionQuery('@foo ', 4)).toEqual({ query: 'foo', start: 0, end: 4 });
    expect(mentionQuery('@foo\n', 5)).toBeNull();
  });

  it('falls back to the mention trigger when the slash text is not a command', () => {
    expect(detectComposerTrigger('email@example', 13)).toBeNull();
    expect(detectComposerTrigger('hello', 5)).toBeNull();
    expect(detectComposerTrigger('hello @src', 10)).toEqual({
      kind: 'mention',
      query: 'src',
      start: 6,
      end: 10,
    });
    expect(detectComposerTrigger('/plan @src', 10)).toEqual({
      kind: 'mention',
      query: 'src',
      start: 6,
      end: 10,
    });
    expect(detectComposerTrigger('@src', 4)?.kind).toBe('mention');
  });
});

describe('subsequenceMatch', () => {
  it('matches case-insensitive subsequences and reports indices', () => {
    expect(subsequenceMatch('mft', 'My File.txt')).toEqual([0, 3, 8]);
    expect(subsequenceMatch('MAIN', 'src/main.rs')).toEqual([4, 5, 6, 7]);
    expect(subsequenceMatch('', 'anything')).toEqual([]);
    expect(subsequenceMatch('inam', 'main.rs')).toBeNull();
    expect(subsequenceMatch('zz', 'main.rs')).toBeNull();
  });
});

describe('filterCommands', () => {
  const commands = [
    command('plan', 'Switch to Plan mode (read-only)'),
    command('build', 'Switch to Build mode'),
    command('compact', 'Compact the conversation context'),
    command('undo', 'Restore the latest file snapshot'),
    command('new', 'Start a fresh session'),
    command('review', 'Review the current changes for bugs and regressions'),
    command('init', 'Create or update AGENTS.md for this repo'),
    command('settings', 'Open Settings'),
    command('model', 'Switch the active model'),
  ];

  it('keeps palette order for an empty query and shows all desktop commands', () => {
    expect(filterCommands(commands, '').map((entry) => entry.name)).toEqual([
      'plan',
      'build',
      'compact',
      'undo',
      'new',
      'review',
      'init',
      'settings',
      'model',
    ]);
    expect(filterCommands(commands, '')).toHaveLength(9);
    const many = Array.from({ length: 20 }, (_, index) => command(`cmd${index}`, 'x'));
    expect(filterCommands(many, '')).toHaveLength(MAX_SLASH_ITEMS);
    expect(filterCommands(commands, '', 0)).toEqual([]);
    expect(filterCommands(commands, '', 3).map((entry) => entry.name)).toEqual([
      'plan',
      'build',
      'compact',
    ]);
  });

  it('ranks name prefixes ahead of description matches, case-insensitively', () => {
    expect(filterCommands(commands, 'PL')[0]?.name).toBe('plan');
    expect(filterCommands(commands, 're')[0]?.name).toBe('review');
    expect(filterCommands(commands, 'mod')[0]?.name).toBe('model');
    expect(filterCommands(commands, 'new')[0]?.name).toBe('new');
  });

  it('matches substrings and subsequences in the command name', () => {
    expect(filterCommands(commands, 'act').map((entry) => entry.name)).toContain('compact');
    expect(filterCommands(commands, 'cmp').map((entry) => entry.name)).toEqual(['compact']);
    expect(filterCommands(commands, 'stg').map((entry) => entry.name)).toEqual(['settings']);
  });

  it('falls back to description substrings and returns nothing for no match', () => {
    expect(filterCommands(commands, 'snapshot').map((entry) => entry.name)).toEqual(['undo']);
    expect(filterCommands(commands, 'session').map((entry) => entry.name)).toEqual(['new']);
    expect(filterCommands(commands, 'zzzz')).toEqual([]);
  });
});

describe('filterWorkspaceFiles', () => {
  it('keeps host order for an empty query and caps results', () => {
    expect(filterWorkspaceFiles(FILES, '')).toEqual(FILES.slice(0, MAX_COMPOSER_ITEMS));
    expect(filterWorkspaceFiles(FILES, '')).toHaveLength(10);
    expect(filterWorkspaceFiles(FILES, '', 0)).toEqual([]);
    expect(filterWorkspaceFiles(FILES, '', 3)).toEqual(['README.md', 'crates/tui/src/tui.rs', 'crates/tui/src/main.rs']);
    expect(filterWorkspaceFiles(FILES, 'zzz')).toEqual([]);
  });

  it('ranks substring hits with earlier and shorter paths first', () => {
    expect(filterWorkspaceFiles(FILES, 'main')).toEqual([
      'src/main.rs',
      'crates/tui/src/main.rs',
    ]);
    expect(filterWorkspaceFiles(FILES, 'tui')[0]).toBe('crates/tui/src/tui.rs');
    expect(filterWorkspaceFiles(FILES, 'src/main')[0]).toBe('src/main.rs');
    expect(filterWorkspaceFiles(FILES, 'src/app')).toEqual(['src/app.tsx']);
  });

  it('is case-insensitive for paths', () => {
    expect(filterWorkspaceFiles(FILES, 'readme')).toEqual(['README.md']);
    expect(filterWorkspaceFiles(FILES, 'README')).toEqual(['README.md']);
    expect(filterWorkspaceFiles(FILES, 'TUI')).toContain('crates/tui/src/tui.rs');
  });

  it('finds subsequence matches when no substring hits', () => {
    expect(filterWorkspaceFiles(FILES, 'rdm')).toEqual(['README.md']);
    expect(filterWorkspaceFiles(FILES, 'pkgj')).toEqual(['package.json']);
  });

  it('always ranks a substring hit above a scattered subsequence hit', () => {
    const files = ['a_b_c/d.rs', 'src/abc.rs'];
    expect(filterWorkspaceFiles(files, 'abc')).toEqual(['src/abc.rs', 'a_b_c/d.rs']);
  });

  it('matches paths containing spaces and caps results at the shared limit', () => {
    const files = ['docs/my file.txt', 'src/main.rs'];
    expect(filterWorkspaceFiles(files, 'my')).toEqual(['docs/my file.txt']);
    expect(filterWorkspaceFiles(files, 'myf')).toEqual(['docs/my file.txt']);
    const many = Array.from({ length: 12 }, (_, index) => `src/file-${index}.ts`);
    expect(filterWorkspaceFiles(many, 'file')).toHaveLength(MAX_COMPOSER_ITEMS);
    expect(filterWorkspaceFiles(many, 'file', 2)).toHaveLength(2);
  });
});

describe('draft insertion', () => {
  it('replaces the @token with @path plus a trailing space and moves the caret past it', () => {
    expect(applyMention('@sr', { start: 0, end: 3 }, 'src/main.rs')).toEqual({
      value: '@src/main.rs ',
      caret: 13,
    });
    expect(applyMention('look @sr', { start: 5, end: 8 }, 'src/main.rs')).toEqual({
      value: 'look @src/main.rs ',
      caret: 18,
    });
  });

  it('keeps text after the caret and handles paths with spaces', () => {
    expect(applyMention('@sr+tail', { start: 0, end: 3 }, 'src/main.rs')).toEqual({
      value: '@src/main.rs +tail',
      caret: 13,
    });
    expect(applyMention('@my', { start: 0, end: 3 }, 'docs/my file.txt')).toEqual({
      value: '@docs/my file.txt ',
      caret: 18,
    });
  });

  it('replaces the slash draft with the selected command template (or clears it)', () => {
    expect(applySlash()).toEqual({ value: '', caret: 0 });
    expect(applySlash('Review the diff: ')).toEqual({
      value: 'Review the diff: ',
      caret: 'Review the diff: '.length,
    });
  });
});

describe('desktop command list', () => {
  const host: ComposerMenu = {
    commands: [
      command('plan', 'Take it slow (host description)'),
      command('build', 'Switch to BUILD mode'),
      command('compact', 'Compact the conversation context'),
      command('undo', 'Restore the latest snapshot'),
      command('clear', 'Start over with a fresh session'),
      command('model', 'Switch the active model'),
      command('sessions', 'Browse and load saved sessions'),
      command('explain', 'Explain a file', {
        builtin: false,
        template: 'Explain $ARGUMENTS in detail.',
        hint: '<path>',
      }),
      command('review', 'Team review checklist', {
        builtin: false,
        template: 'Review against our team checklist: $ARGUMENTS',
      }),
    ],
    files: ['README.md'],
  };

  it('merges host built-ins with opencode-like desktop names and custom templates', () => {
    const commands = buildDesktopCommands(host);
    expect(commands.map((entry) => entry.name)).toEqual([
      'plan',
      'build',
      'compact',
      'undo',
      'new',
      'init',
      'settings',
      'model',
      'rename',
      'export',
      'open',
      'fork',
      'explain',
      'review',
    ]);
    // TUI-only names are never shown as dead desktop items.
    expect(commands.some((entry) => entry.name === 'sessions')).toBe(false);
    expect(commands.some((entry) => entry.name === 'clear')).toBe(false);
    // The host's descriptions/aliases are reused.
    expect(commands.find((entry) => entry.name === 'plan')?.description).toBe(
      'Take it slow (host description)',
    );
    expect(commands.find((entry) => entry.name === 'new')?.description).toBe(
      'Start over with a fresh session',
    );
    // Custom templates keep their body and hint, and shadow a same-named
    // desktop command instead of duplicating it.
    const explain = commands.find((entry) => entry.name === 'explain');
    expect(explain?.builtin).toBe(false);
    expect(explain?.template).toBe('Explain $ARGUMENTS in detail.');
    expect(explain?.hint).toBe('<path>');
    const review = commands.filter((entry) => entry.name === 'review');
    expect(review).toHaveLength(1);
    expect(review[0]?.template).toBe('Review against our team checklist: $ARGUMENTS');
  });

  it('falls back to the local built-ins when the host menu is unavailable', () => {
    const commands = buildDesktopCommands(null);
    expect(commands.map((entry) => entry.name)).toEqual([
      'plan',
      'build',
      'compact',
      'undo',
      'new',
      'review',
      'init',
      'settings',
      'model',
      'rename',
      'export',
      'open',
      'fork',
    ]);
    expect(commands.every((entry) => entry.builtin && entry.template === null)).toBe(true);
    for (const entry of commands) {
      expect(entry.description.trim().length).toBeGreaterThan(0);
    }
    expect(buildDesktopCommands({ commands: [], files: [] }).map((entry) => entry.name)).toEqual(
      commands.map((entry) => entry.name),
    );
  });

  it('keeps every built-in slash command visible for the bare `/` query (including /fork)', () => {
    const commands = buildDesktopCommands(null);
    const visible = filterCommands(commands, '');
    expect(visible.map((entry) => entry.name)).toEqual([
      'plan',
      'build',
      'compact',
      'undo',
      'new',
      'review',
      'init',
      'settings',
      'model',
      'rename',
      'export',
      'open',
      'fork',
    ]);
    expect(visible).toHaveLength(13);
    expect(MAX_SLASH_ITEMS).toBeGreaterThanOrEqual(visible.length);
    expect(visible[visible.length - 1]?.name).toBe('fork');
    // The workspace-file mention cap stays at ten rows.
    expect(MAX_COMPOSER_ITEMS).toBe(10);
    expect(filterCommands(commands, 're').map((entry) => entry.name)).toContain('rename');
    expect(filterCommands(commands, 'export').map((entry) => entry.name)).toEqual(['export']);
    expect(filterCommands(commands, 'palette').map((entry) => entry.name)).toEqual(['open']);
    expect(filterCommands(commands, 'fork').map((entry) => entry.name)).toEqual(['fork']);
  });

  it('prefills review and init prompts and exposes the opencode placeholder', () => {
    expect(COMPOSER_PLACEHOLDER).toBe('Ask anything…');
    expect(COMPOSER_QUEUE_PLACEHOLDER).toBe('Queue a follow-up…');
    expect(COMPOSER_QUEUE_PLACEHOLDER).not.toBe(COMPOSER_PLACEHOLDER);
    expect(commandPrefill('review')).toBe(REVIEW_PROMPT);
    expect(commandPrefill('INIT')).toBe(INIT_PROMPT);
    expect(commandPrefill('plan')).toBeNull();
    expect(commandPrefill('explain')).toBeNull();
    expect(REVIEW_PROMPT).toContain('diff');
    expect(INIT_PROMPT).toContain('AGENTS.md');
    // Prefill prompts are editable drafts, never shell commands.
    expect(REVIEW_PROMPT.startsWith('/')).toBe(false);
    expect(INIT_PROMPT.startsWith('/')).toBe(false);
  });
});
