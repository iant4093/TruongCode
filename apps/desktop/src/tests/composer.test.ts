// Pure composer popup logic: `/` command detection + filtering, `@` workspace
// file mentions, fuzzy ranking, draft insertion and the desktop command list.
import { describe, expect, it } from 'vitest';
import type {
  AgentOption,
  ComposerCommand,
  ComposerMcpPrompt,
  ComposerMenu,
  ComposerSkill,
  HomeSession,
} from '../contract';
import {
  COMPOSER_PLACEHOLDER,
  COMPOSER_QUEUE_PLACEHOLDER,
  INIT_PROMPT,
  MAX_AGENT_ITEMS,
  MAX_COMPOSER_ITEMS,
  MAX_SESSION_ITEMS,
  MAX_SKILL_ITEMS,
  MAX_SLASH_ITEMS,
  MENTION_EMPTY_LABEL,
  MENTION_EMPTY_LABEL_FILES_ONLY,
  MENTION_EMPTY_LABEL_SESSIONS,
  MENTION_EMPTY_LABEL_SKILLS,
  MENTION_GROUP_LABELS,
  REVIEW_PROMPT,
  applyMention,
  applySlash,
  buildDesktopCommands,
  desktopAction,
  buildMcpPromptArguments,
  buildMentionItems,
  commandPrefill,
  directoryArgument,
  detectComposerTrigger,
  filterAgents,
  filterCommands,
  filterSkills,
  filterWorkspaceFiles,
  groupMentionItems,
  indexedDirectories,
  isMentionableSkillId,
  matchMcpPromptDraft,
  mcpPromptUsage,
  parseMcpPromptArguments,
  validateMcpPromptDraft,
  mentionEmptyLabel,
  mentionQuery,
  removeMention,
  slashQuery,
  stepMentionIndex,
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
  it('derives unique directory choices only from indexed workspace files', () => {
    expect(indexedDirectories([
      'a/deep dir/file', 'a/deep dir/other', 'a/src/file', 'README', '/outside/file',
      '../outside/file', 'c:/outside/file', 'a/../outside/file', 'a/bad\nname/file',
    ])).toEqual(['a', 'a/deep dir', 'a/src']);
  });

  it('recognizes only the complete /cd token and preserves literal paths', () => {
    expect(directoryArgument('/cd')).toBe('');
    expect(directoryArgument('/cd --reset')).toBeNull();
    expect(directoryArgument('  /CD path with spaces  ')).toBe('path with spaces');
    expect(directoryArgument('/cd C:\\dev\\workspace')).toBe('C:\\dev\\workspace');
    expect(directoryArgument('/cd ./--reset')).toBe('./--reset');
    expect(directoryArgument('/cdrom files')).toBeUndefined();
    expect(directoryArgument('explain /cd foo')).toBeUndefined();
    expect(commandPrefill('cd')).toBe('/cd ');
  });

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

describe('submitted desktop actions', () => {
  it('recognizes exact local names and leaves custom and MCP command tokens untouched', () => {
    for (const name of ['agent', 'rename', 'open', 'compact', 'new', 'fast', 'speed', 'reload', 'todos']) {
      expect(desktopAction(' /' + name + '  ')).toEqual({ name, words: '' });
    }
    for (const text of ['/agent-tests', '/agent:run hello', '/renamed', 'explain /agent', '/toString']) {
      expect(desktopAction(text)).toBeNull();
    }
    expect(desktopAction('/agent review')).toEqual({ name: 'agent', words: 'review' });
    expect(desktopAction('/rename  🌱 Review the build  ')).toEqual({ name: 'rename', words: '🌱 Review the build' });
    expect(desktopAction('/model unknown')?.error).toBeTruthy();
  });

  it('rejects terminal controls, newlines and bidi marks before trimming a title', () => {
    for (const bad of ['\n', '\t', '\r', '\u0000', '\x1b[2J', '\u0085', '\u2028', '\u202e', '\u2066']) {
      const result = desktopAction('/rename title' + bad);
      expect(result?.error).toBeTruthy();
      expect(result?.words).toBe('');
    }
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
    const many = Array.from({ length: MAX_SLASH_ITEMS + 1 }, (_, index) => command(`cmd${index}`, 'x'));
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
    skills: [],
    mcp_prompts: [],
  };

  it('merges host built-ins with opencode-like desktop names and custom templates', () => {
    const commands = buildDesktopCommands(host);
    expect(commands.map((entry) => entry.name)).toEqual([
      'compact',
      'undo',
      'redo',
      'new',
      'init',
      'settings',
      'secret',
      'connect',
      'model',
      'agent',
      'rename',
      'export',
      'import',
      'open',
      'fork',
      'cd',
      'terminal',
      'mcp',
      'todos',
      'goal',
      'reload',
      'btw',
      'explain',
      'review',
    ]);
    // TUI-only names are never shown as dead desktop items.
    expect(commands.some((entry) => entry.name === 'sessions')).toBe(false);
    expect(commands.some((entry) => entry.name === 'clear')).toBe(false);
    // T60: the TUI's /plan and /build mode switches are hidden on the desktop —
    // the desktop is always the straight agentic flow (no agent/mode picker).
    expect(commands.some((entry) => entry.name === 'plan' || entry.name === 'build')).toBe(false);
    // The host's descriptions/aliases are reused.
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
      'compact',
      'undo',
      'redo',
      'new',
      'review',
      'init',
      'settings',
      'secret',
      'connect',
      'model',
      'agent',
      'rename',
      'export',
      'import',
      'open',
      'fork',
      'cd',
      'terminal',
      'mcp',
      'todos',
      'goal',
      'reload',
      'btw',
    ]);
    expect(commands.every((entry) => entry.builtin && entry.template === null)).toBe(true);
    for (const entry of commands) {
      expect(entry.description.trim().length).toBeGreaterThan(0);
    }
    expect(
      buildDesktopCommands({ commands: [], files: [], skills: [], mcp_prompts: [] }).map(
        (entry) => entry.name,
      ),
    ).toEqual(commands.map((entry) => entry.name));
  });

  it('keeps every built-in slash command visible for the bare `/` query (including T69 extras)', () => {
    const commands = buildDesktopCommands(null);
    const visible = filterCommands(commands, '');
    const expected = [
      'compact',
      'undo',
      'redo',
      'new',
      'review',
      'init',
      'settings',
      'secret',
      'connect',
      'model',
      'agent',
      'rename',
      'export',
      'import',
      'open',
      'fork',
      'cd',
      'terminal',
      'mcp',
      'todos',
      'goal',
      'reload',
      'btw',
    ];
    expect(visible.map((entry) => entry.name)).toEqual(expected);
    expect(visible).toHaveLength(expected.length);
    expect(visible.some((entry) => entry.name === 'plan' || entry.name === 'build')).toBe(false);
    expect(MAX_SLASH_ITEMS).toBeGreaterThanOrEqual(visible.length);
    expect(visible[visible.length - 2]?.name).toBe('reload');
    expect(visible[visible.length - 1]?.name).toBe('btw');
    // T69: /terminal, /mcp and /reload are real desktop built-ins with
    // concise descriptions, and keep their literal names for filtering.
    expect(visible.find((entry) => entry.name === 'terminal')?.description).toBe(
      'Show or hide the terminal panel',
    );
    expect(visible.find((entry) => entry.name === 'mcp')?.description).toBe(
      'Open MCP servers in Settings',
    );
    expect(visible.find((entry) => entry.name === 'reload')?.description).toBe(
      'Reload settings, agents and skills from disk',
    );
    expect(filterCommands(commands, 'terminal').map((entry) => entry.name)).toEqual(['terminal']);
    expect(filterCommands(commands, 'mcp').map((entry) => entry.name)).toEqual(['mcp']);
    expect(filterCommands(commands, 'reload').map((entry) => entry.name)).toEqual(['reload']);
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

// ---------------------------------------------------------------------------
// T33: `@` skills mentions (grouped Skills + Files)
// ---------------------------------------------------------------------------

function skill(
  id: string,
  name: string,
  description: string | null,
  overrides: Partial<ComposerSkill> = {},
): ComposerSkill {
  return {
    id,
    name,
    description,
    scope: 'project',
    path: `/work/.opencode/skills/${id}/SKILL.md`,
    ...overrides,
  };
}

const SKILLS: ComposerSkill[] = [
  skill('commit-messages', 'Commit Messages', 'Draft concise conventional commit messages.', {
    scope: 'global',
    path: '/home/u/.config/opencode-rs/skills/commit-messages/SKILL.md',
  }),
  skill('release-notes', 'Release Notes', 'Write user-facing release notes from the pending diff.'),
  skill('deploy-check', 'Deploy Checklist', 'Pre-flight checks before a production deploy.'),
];

const MENTION_FILES = ['README.md', 'src/main.rs', 'docs/deploy.md', 'src/release.ts', 'crates/tui/src/tui.rs'];

const SESSION_A = '550e8400-e29b-41d4-a716-446655440000';
const SESSION_B = '6ba7b810-9dad-11d1-80b4-00c04fd430c8';
const SESSION_RELEASE = '9f1c2d3e-4a5b-4c6d-8e7f-0a1b2c3d4e5f';

/** T44 fixture: newest first (SESSION_RELEASE → SESSION_B → SESSION_A). */
const MENTION_SESSIONS: HomeSession[] = [
  {
    id: SESSION_A,
    parent_id: null,
    title: 'Harden the AgentRunner stream',
    mode: 'build',
    model_id: 'anthropic/claude-sonnet-4-5',
    workspace_path: '/Users/ian/projects/TruongCode',
    created_at: 1_700_000_000_000,
    updated_at: 1_700_100_000_000,
  },
  {
    id: SESSION_B,
    parent_id: null,
    title: 'Design notes for the release',
    mode: 'plan',
    model_id: 'anthropic/claude-sonnet-4-5',
    workspace_path: '/Users/ian/projects/notes',
    created_at: 1_700_000_000_000,
    updated_at: 1_700_200_000_000,
  },
  {
    id: SESSION_RELEASE,
    parent_id: null,
    title: 'Release checklist follow-up',
    mode: 'build',
    model_id: 'anthropic/claude-sonnet-4-5',
    workspace_path: '/Users/ian/projects/TruongCode',
    created_at: 1_700_000_000_000,
    updated_at: 1_700_300_000_000,
  },
];

function skillIds(items: ReturnType<typeof buildMentionItems>): string[] {
  return items.filter((item) => item.kind === 'skill').map((item) => item.skill.id);
}

function filePaths(items: ReturnType<typeof buildMentionItems>): string[] {
  return items.filter((item) => item.kind === 'file').map((item) => item.path);
}

function sessionIds(items: ReturnType<typeof buildMentionItems>): string[] {
  return items.filter((item) => item.kind === 'session').map((item) => item.session.id);
}

describe('skill mention helpers', () => {
  it('filters skills by hyphenated id, name and description, case-insensitively', () => {
    expect(filterSkills(SKILLS, '').map((entry) => entry.id)).toEqual([
      'commit-messages',
      'release-notes',
      'deploy-check',
    ]);
    expect(filterSkills(SKILLS, 'rel').map((entry) => entry.id)).toEqual(['release-notes']);
    expect(filterSkills(SKILLS, 'release-notes').map((entry) => entry.id)).toEqual(['release-notes']);
    expect(filterSkills(SKILLS, 'notes').map((entry) => entry.id)).toEqual(['release-notes']);
    expect(filterSkills(SKILLS, 'MESSAGES').map((entry) => entry.id)).toEqual(['commit-messages']);
    // Description matches are the fallback: "production deploy" only exists in a description.
    expect(filterSkills(SKILLS, 'production deploy').map((entry) => entry.id)).toEqual(['deploy-check']);
    expect(filterSkills(SKILLS, 'conventional').map((entry) => entry.id)).toEqual(['commit-messages']);
    // Fuzzy subsequence fallback across all three fields.
    expect(filterSkills(SKILLS, 'rln')).toContainEqual(SKILLS[1]);
    expect(filterSkills(SKILLS, 'zzzz')).toEqual([]);
  });

  it('caps skill rows, keeps host order for an empty query and tolerates a zero limit', () => {
    expect(filterSkills(SKILLS, '', 2).map((entry) => entry.id)).toEqual([
      'commit-messages',
      'release-notes',
    ]);
    expect(filterSkills(SKILLS, '')).toHaveLength(3);
    expect(filterSkills(SKILLS, '', 0)).toEqual([]);
    const many = Array.from({ length: MAX_SKILL_ITEMS + 4 }, (_, index) =>
      skill(`skill-${index}`, `Skill ${index}`, 'x'),
    );
    expect(filterSkills(many, '')).toHaveLength(MAX_SKILL_ITEMS);
    expect(filterSkills(many, 'skill', 3)).toHaveLength(3);
  });

  it('only offers mention-safe ids in the popup, keeping odd ids available to the model', () => {
    expect(isMentionableSkillId('release-notes')).toBe(true);
    expect(isMentionableSkillId('web.perf_v2')).toBe(true);
    expect(isMentionableSkillId('技能')).toBe(true);
    expect(isMentionableSkillId('')).toBe(false);
    expect(isMentionableSkillId('has space')).toBe(false);
    expect(isMentionableSkillId('line\nbreak')).toBe(false);
    expect(isMentionableSkillId('@already')).toBe(false);
    const odd = skill('has space', 'Space Skill', 'Cannot be one @token.');
    const items = buildMentionItems([], [odd], [], '');
    expect(items).toEqual([]);
    expect(mentionEmptyLabel([odd])).toBe(MENTION_EMPTY_LABEL_FILES_ONLY);
  });

  it('puts matching Skills before matching Files and keeps host order for empty queries', () => {
    const empty = buildMentionItems(MENTION_FILES, SKILLS, [], '', { skills: 2, files: 3 });
    expect(empty.map((item) => item.kind)).toEqual(['skill', 'skill', 'file', 'file', 'file']);
    expect(skillIds(empty)).toEqual(['commit-messages', 'release-notes']);
    expect(filePaths(empty)).toEqual(['README.md', 'src/main.rs', 'docs/deploy.md']);

    const release = buildMentionItems(MENTION_FILES, SKILLS, [], 'rel');
    expect(release.map((item) => item.kind)).toEqual(['skill', 'file']);
    expect(skillIds(release)).toEqual(['release-notes']);
    // File matching is unchanged: the same filter/ranking as before T33.
    expect(filePaths(release)).toEqual(filterWorkspaceFiles(MENTION_FILES, 'rel'));

    const deploy = buildMentionItems(MENTION_FILES, SKILLS, [], 'deploy');
    expect(skillIds(deploy)).toEqual(['deploy-check']);
    expect(filePaths(deploy)).toEqual(filterWorkspaceFiles(MENTION_FILES, 'deploy'));
    expect(deploy.map((item) => item.kind)).toEqual(['skill', 'file']);
  });

  it('keeps files-only matches unchanged when no skill matches a query', () => {
    const items = buildMentionItems(MENTION_FILES, SKILLS, [], 'README');
    expect(skillIds(items)).toEqual([]);
    expect(filePaths(items)).toEqual(['README.md']);
    const filesOnly = buildMentionItems(MENTION_FILES, [], [], 'main');
    expect(filesOnly.every((item) => item.kind === 'file')).toBe(true);
    expect(filePaths(filesOnly)).toEqual(filterWorkspaceFiles(MENTION_FILES, 'main'));
  });

  it('groups the flat list into Skills and Files sections with flat keyboard start indexes', () => {
    const items = buildMentionItems(MENTION_FILES, SKILLS, [], '', { skills: 3, files: 2 });
    const groups = groupMentionItems(items);
    expect(groups.map((group) => [group.kind, group.label, group.start, group.items.length])).toEqual([
      ['skill', MENTION_GROUP_LABELS.skill, 0, 3],
      ['file', MENTION_GROUP_LABELS.file, 3, 2],
    ]);
    expect(groups[0].label).toBe('Skills');
    expect(groups[1].label).toBe('Files');

    // A files-only result renders just the Files section, starting at index 0.
    const filesOnly = groupMentionItems(buildMentionItems(MENTION_FILES, SKILLS, [], 'README'));
    expect(filesOnly).toHaveLength(1);
    expect(filesOnly[0].kind).toBe('file');
    expect(filesOnly[0].start).toBe(0);
    expect(groupMentionItems([])).toEqual([]);
  });

  it('keyboard stepping crosses group boundaries and wraps at both ends', () => {
    const items = buildMentionItems(MENTION_FILES, SKILLS, [], '', { skills: 2, files: 2 });
    // [skill, skill, file, file]: index 1 → 2 enters the Files group.
    expect(items.map((item) => item.kind)).toEqual(['skill', 'skill', 'file', 'file']);
    expect(stepMentionIndex(0, 1, items.length)).toBe(1);
    expect(stepMentionIndex(1, 1, items.length)).toBe(2);
    expect(stepMentionIndex(2, 1, items.length)).toBe(3);
    expect(stepMentionIndex(3, 1, items.length)).toBe(0);
    expect(stepMentionIndex(0, -1, items.length)).toBe(3);
    expect(stepMentionIndex(2, -1, items.length)).toBe(1);
    // Out-of-range state clamps first; empty lists stay at zero.
    expect(stepMentionIndex(99, 1, items.length)).toBe(0);
    expect(stepMentionIndex(0, 1, 0)).toBe(0);
  });

  it('shows a non-selectable no-results empty state with skill-aware wording', () => {
    expect(buildMentionItems(MENTION_FILES, SKILLS, [], 'zzzz')).toEqual([]);
    expect(groupMentionItems([])).toEqual([]);
    expect(mentionEmptyLabel(SKILLS)).toBe(MENTION_EMPTY_LABEL_SKILLS);
    expect(mentionEmptyLabel(SKILLS)).toBe('No matching files or skills');
    expect(mentionEmptyLabel(SKILLS, MENTION_SESSIONS)).toBe(MENTION_EMPTY_LABEL);
    expect(mentionEmptyLabel(SKILLS, MENTION_SESSIONS)).toBe(
      'No matching files, skills, or sessions',
    );
    expect(mentionEmptyLabel([], MENTION_SESSIONS)).toBe(MENTION_EMPTY_LABEL_SESSIONS);
    expect(mentionEmptyLabel([], MENTION_SESSIONS)).toBe('No matching files or sessions');
    expect(mentionEmptyLabel([])).toBe(MENTION_EMPTY_LABEL_FILES_ONLY);
    expect(mentionEmptyLabel([])).toBe('No matching files');
  });

  it('inserts a skill mention as the natural @<id> token with a trailing space', () => {
    // Selecting the top row for `@rel` (release-notes) via applyMention.
    const items = buildMentionItems(MENTION_FILES, SKILLS, [], 'rel');
    expect(items[0]).toEqual({ kind: 'skill', skill: SKILLS[1] });
    const trigger = mentionQuery('use @rel', 8);
    expect(trigger).toEqual({ query: 'rel', start: 4, end: 8 });
    const inserted = applyMention('use @rel', { start: 4, end: 8 }, 'release-notes');
    expect(inserted).toEqual({ value: 'use @release-notes ', caret: 'use @release-notes '.length });
    // The hyphenated mention token is still detected while typing and closes
    // once the inserted trailing space lands.
    expect(mentionQuery('use @release-notes', 18)).toEqual({
      query: 'release-notes',
      start: 4,
      end: 18,
    });
    expect(detectComposerTrigger('use @release-notes ', 19)).toBeNull();
    // Text after the caret is preserved, same as file mentions.
    expect(applyMention('@rel+tail', { start: 0, end: 4 }, 'release-notes')).toEqual({
      value: '@release-notes +tail',
      caret: 15,
    });
  });

  it('keeps OpenCode-style skill mentions and file mentions distinguishable in the flat list', () => {
    const items = buildMentionItems(['release-notes'], [SKILLS[1]], [], 'rel');
    expect(items).toHaveLength(2);
    expect(items[0].kind).toBe('skill');
    expect(items[1]).toEqual({ kind: 'file', path: 'release-notes' });
    // Both insert the same text, but only the skill row carries the badge/branch.
    expect(applyMention('@rel', { start: 0, end: 4 }, SKILLS[1].id).value).toBe('@release-notes ');
    expect(applyMention('@rel', { start: 0, end: 4 }, 'release-notes').value).toBe('@release-notes ');
  });
});

describe('session mention helpers (T44)', () => {
  it('puts matching Skills before Sessions before Files and caps each group', () => {
    const empty = buildMentionItems(MENTION_FILES, SKILLS, MENTION_SESSIONS, '', {
      skills: 2,
      sessions: 2,
      files: 2,
    });
    expect(empty.map((item) => item.kind)).toEqual([
      'skill',
      'skill',
      'session',
      'session',
      'file',
      'file',
    ]);
    expect(skillIds(empty)).toEqual(['commit-messages', 'release-notes']);
    // Empty queries keep the host's newest-first session order.
    expect(sessionIds(empty)).toEqual([SESSION_RELEASE, SESSION_B]);
    expect(filePaths(empty)).toEqual(['README.md', 'src/main.rs']);

    const release = buildMentionItems(MENTION_FILES, SKILLS, MENTION_SESSIONS, 'release');
    expect(release.map((item) => item.kind)).toEqual(['skill', 'session', 'session', 'file']);
    expect(skillIds(release)).toEqual(['release-notes']);
    expect(sessionIds(release)).toEqual([SESSION_RELEASE, SESSION_B]);
    expect(filePaths(release)).toEqual(['src/release.ts']);
  });

  it('caps the Sessions group at MAX_SESSION_ITEMS newest-first', () => {
    const many: HomeSession[] = Array.from({ length: MAX_SESSION_ITEMS + 3 }, (_, index) => ({
      ...MENTION_SESSIONS[0]!,
      id: `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`,
      title: `Thread ${index}`,
      updated_at: 1_700_000_000_000 + index * 1_000,
    }));
    const items = buildMentionItems([], [], many, '');
    expect(items).toHaveLength(MAX_SESSION_ITEMS);
    expect(items.every((item) => item.kind === 'session')).toBe(true);
    expect(sessionIds(items)[0]).toBe(many[many.length - 1]!.id);
    expect(buildMentionItems([], [], many, '', { sessions: 0 })).toEqual([]);
  });

  it('splits Skills, Sessions and Files groups with flat keyboard indexes', () => {
    const items = buildMentionItems(MENTION_FILES, SKILLS, MENTION_SESSIONS, '', {
      skills: 2,
      sessions: 2,
      files: 2,
    });
    const groups = groupMentionItems(items);
    expect(groups.map((group) => [group.kind, group.label, group.start, group.items.length])).toEqual([
      ['skill', MENTION_GROUP_LABELS.skill, 0, 2],
      ['session', MENTION_GROUP_LABELS.session, 2, 2],
      ['file', MENTION_GROUP_LABELS.file, 4, 2],
    ]);
    expect(MENTION_GROUP_LABELS).toEqual({
      attachment: 'Attachments',
      skill: 'Skills',
      agent: 'Agents',
      session: 'Sessions',
      file: 'Files',
      project: 'Projects',
      model: 'Models',
    });

    // No skills: Sessions first, then Files, both starting at their flat index.
    const sessionsAndFiles = groupMentionItems(
      buildMentionItems(MENTION_FILES, [], MENTION_SESSIONS, ''),
    );
    expect(sessionsAndFiles.map((group) => [group.kind, group.start, group.items.length])).toEqual([
      ['session', 0, 3],
      ['file', 3, MENTION_FILES.length],
    ]);

    // Files-only results still render one Files section starting at index 0.
    const filesOnly = groupMentionItems(buildMentionItems(MENTION_FILES, [], [], 'README'));
    expect(filesOnly).toHaveLength(1);
    expect(filesOnly[0]!.kind).toBe('file');
    expect(filesOnly[0]!.start).toBe(0);
  });

  it('searches sessions by title, project basename, id and @session: token query', () => {
    expect(sessionIds(buildMentionItems([], [], MENTION_SESSIONS, 'notes'))).toEqual([SESSION_B]);
    expect(sessionIds(buildMentionItems([], [], MENTION_SESSIONS, 'truongcode'))).toEqual([
      SESSION_RELEASE,
      SESSION_A,
    ]);
    expect(sessionIds(buildMentionItems([], [], MENTION_SESSIONS, '550e8400'))).toEqual([SESSION_A]);
    expect(sessionIds(buildMentionItems([], [], MENTION_SESSIONS, 'session:550e8400'))).toEqual([
      SESSION_A,
    ]);
    // A session-only query returns just the Sessions group (skills/files do
    // not match "design").
    const design = buildMentionItems(MENTION_FILES, SKILLS, MENTION_SESSIONS, 'design');
    expect(design.map((item) => item.kind)).toEqual(['session']);
    expect(sessionIds(design)).toEqual([SESSION_B]);
  });

  it('inserts a session mention as @session:<uuid> with a trailing space', () => {
    const target = `session:${SESSION_RELEASE}`;
    const inserted = applyMention('see @rel', { start: 4, end: 8 }, target);
    expect(inserted).toEqual({
      value: `see @session:${SESSION_RELEASE} `,
      caret: `see @session:${SESSION_RELEASE} `.length,
    });
    // The mention trigger closes once the trailing space lands, just like
    // skill/file mentions.
    expect(mentionQuery(inserted.value, inserted.caret)).toBeNull();
    expect(detectComposerTrigger(inserted.value, inserted.caret)).toBeNull();
    // Text after the caret is preserved and the caret stays after the space.
    const withTail = applyMention('@rel+tail', { start: 0, end: 4 }, target);
    expect(withTail.value).toBe(`@session:${SESSION_RELEASE} +tail`);
    expect(withTail.caret).toBe(`@session:${SESSION_RELEASE} `.length);

    // Typing the token prefix still drives the popup: `@session:9f1c` filters
    // Sessions to that id (and not Skills/Files).
    const trigger = mentionQuery('@session:9f1c', 13);
    expect(trigger).toEqual({ query: 'session:9f1c', start: 0, end: 13 });
    expect(trigger).not.toBeNull();
    const items = buildMentionItems(MENTION_FILES, SKILLS, MENTION_SESSIONS, trigger!.query);
    expect(items.map((item) => item.kind)).toEqual(['session']);
    expect(sessionIds(items)).toEqual([SESSION_RELEASE]);
  });

  it('leaves skill/file insertion untouched when a session group exists', () => {
    const skillInsert = applyMention('use @rel', { start: 4, end: 8 }, SKILLS[1]!.id);
    expect(skillInsert.value).toBe('use @release-notes ');
    const fileInsert = applyMention('@REA', { start: 0, end: 4 }, 'README.md');
    expect(fileInsert.value).toBe('@README.md ');
  });
});


// ---------------------------------------------------------------------------
// T57 — MCP prompts as composer slash commands
// ---------------------------------------------------------------------------

const mcpPrompt = (overrides: Partial<ComposerMcpPrompt> = {}): ComposerMcpPrompt => ({
  connection: 'first-client', command: 'demo:review',
  server: 'demo',
  name: 'review',
  title: 'Code Review',
  description: 'Review a topic with the demo server',
  arguments: [
    { name: 'topic', description: 'what to review', required: true },
    { name: 'style', description: 'short or long', required: false },
  ],
  hint: '<topic> [style]',
  ...overrides,
});

describe('MCP prompt slash commands (T57)', () => {
  const reviewed = (raw: string) => validateMcpPromptDraft(
    matchMcpPromptDraft('/demo:review ' + raw, [mcpPrompt()])!,
  );

  it('rejects incomplete or concatenated quote groups before exposing any argument', () => {
    for (const raw of [
      "'", '"', "don't 'unfinished", "src/O'Neill.rs '", 'odd"word "unfinished',
      '"incomplete"tail', "'x'y", "'one''two'", "[Image 1]'oops", "[image  2]'ok'",
      "start\uFEFF'", '"closed" "" "forgotten', '"many words"tail',
    ]) {
      expect(reviewed(raw), raw).toEqual({
        ok: false, arguments: {}, usage: '/demo:review <topic> [style]',
        error: 'Close each quoted argument and leave a space between values.',
      });
    }
    expect(parseMcpPromptArguments("don't 'unfinished")).toEqual(["don't", 'unfinished']);
  });

  it('ignores syntax inside an approved filename and still validates every quote outside it', () => {
    const label = '🗂/Ada "draft" and O\'Neil.rs#7-10';
    const linked = '@' + label;
    const check = (raw: string) => {
      const draft = '/demo:review\t' + raw + ' \n';
      const match = matchMcpPromptDraft(draft, [mcpPrompt()], [{
        id: 'a', name: label, media_type: 'text/plain', data: '', size: 0,
        mentions: [{ start: draft.indexOf(linked), label }],
      }])!;
      expect(match.rawArgs).toBe(raw);
      return validateMcpPromptDraft(match);
    };
    expect(check(linked).arguments).toEqual({ topic: linked });
    expect(check('"' + linked + '"\u00a0"two words"').arguments).toEqual({ topic: linked, style: 'two words' });
    expect(check("[Image 1]\t'" + linked + "'").arguments).toEqual({ topic: '[Image 1]', style: linked });
    for (const raw of [linked + ' "unfinished', '"' + linked, linked + " 'a'b", "'" + linked + "'tail"]) {
      expect(check(raw), raw).toMatchObject({
        ok: false, arguments: {}, error: 'Close each quoted argument and leave a space between values.',
      });
    }
    expect(reviewed('@Report Notes.rs').arguments).toEqual({ topic: '@Report', style: 'Notes.rs' });
  });

  it('preserves literal paths, contractions and deliberate empty and quoted values for delivery', () => {
    for (const [raw, topic, style] of [
      [`don't "Ada's notes"`, "don't", "Ada's notes"],
      [`src/O'Neill.rs ''`, "src/O'Neill.rs", ''],
      [`"Ada's report.md" 'say "hello"'`, "Ada's report.md", 'say "hello"'],
      [String.raw`C:\Ada's\a.rs [Image  1]`, String.raw`C:\Ada's\a.rs`, '[Image  1]'],
      ['a"b c"d', 'a"b', 'c"d'],
      [`文\u00A0'東京 駅'`, '文', '東京 駅'],
    ] as const) {
      expect(reviewed(raw), raw).toMatchObject({ ok: true, arguments: { topic, style }, error: null });
    }
    expect(reviewed('').error).toContain('needs topic');
    expect(reviewed('one two three').error).toContain('Too many arguments');
  });

  it('parses OpenCode-style positional arguments keeping quoted strings whole', () => {
    expect(parseMcpPromptArguments("don't \"Ada's book\" user's")).toEqual([
      "don't", "Ada's book", "user's",
    ]);
    expect(parseMcpPromptArguments('"unfinished word')).toEqual(['unfinished', 'word']);
    expect(parseMcpPromptArguments("'a'b \"two\nlines\" [Image  2]")).toEqual([
      "'a'b", 'two\nlines', '[Image  2]',
    ]);
    expect(parseMcpPromptArguments('src/app.ts "fix the bug" \'two words\'')).toEqual([
      'src/app.ts',
      'fix the bug',
      'two words',
    ]);
    expect(parseMcpPromptArguments('  ')).toEqual([]);
    expect(parseMcpPromptArguments('[Image 1] look')).toEqual(['[Image 1]', 'look']);
    // Unquoted arguments containing colons, slashes and equals stay intact.
    expect(parseMcpPromptArguments('file:///x=1 key=value')).toEqual(['file:///x=1', 'key=value']);
  });

  it('matches only an exact connected MCP prompt command at the start of the draft', () => {
    const prompts = [mcpPrompt()];
    const match = matchMcpPromptDraft('/demo:review src/app.ts "hot fix"', prompts);
    expect(match?.prompt.name).toBe('review');
    expect(match?.args).toEqual(['src/app.ts', 'hot fix']);
    expect(match?.rawArgs).toBe('src/app.ts "hot fix"');
    expect(matchMcpPromptDraft('/demo:review', prompts)?.args).toEqual([]);
    expect(matchMcpPromptDraft('/demo:review ', prompts)?.args).toEqual([]);
    // No partial/prefix/case-folded matches, and ordinary prompts never match.
    expect(matchMcpPromptDraft('/demo:reviews x', prompts)).toBeNull();
    expect(matchMcpPromptDraft('/Demo:Review x', prompts)).toBeNull();
    expect(matchMcpPromptDraft('/plan', prompts)).toBeNull();
    expect(matchMcpPromptDraft('hello /demo:review', prompts)).toBeNull();
    expect(matchMcpPromptDraft('/demo:review\nsecond line', prompts)?.args).toEqual([
      'second',
      'line',
    ]);
  });

  it('validates required, optional and extra positional arguments with exact usage', () => {
    const prompt = mcpPrompt();
    expect(mcpPromptUsage(prompt)).toBe('/demo:review <topic> [style]');
    const missing = buildMcpPromptArguments(prompt, []);
    expect(missing.ok).toBe(false);
    expect(missing.error).toContain('needs topic');
    expect(missing.error).toContain('Usage: /demo:review <topic> [style]');
    const requiredOnly = buildMcpPromptArguments(prompt, ['the diff']);
    expect(requiredOnly.ok).toBe(true);
    expect(requiredOnly.arguments).toEqual({ topic: 'the diff' });
    const withOptional = buildMcpPromptArguments(prompt, ['the diff', 'short']);
    expect(withOptional.ok).toBe(true);
    expect(withOptional.arguments).toEqual({ topic: 'the diff', style: 'short' });
    const tooMany = buildMcpPromptArguments(prompt, ['one', 'two', 'three']);
    expect(tooMany.ok).toBe(false);
    expect(tooMany.error).toContain('Too many arguments');
    expect(tooMany.error).toContain('Usage: /demo:review <topic> [style]');
    const noArgs = mcpPrompt({ command: 'demo:ping', name: 'ping', arguments: [], hint: null });
    expect(mcpPromptUsage(noArgs)).toBe('/demo:ping');
    expect(buildMcpPromptArguments(noArgs, []).ok).toBe(true);
    expect(buildMcpPromptArguments(noArgs, ['surprise']).error).toContain('does not take arguments');
  });

  it('appends connected MCP prompts after custom commands with an MCP payload', () => {
    const menu: ComposerMenu = {
      commands: [command('explain', 'Explain a file', { builtin: false, template: 'Explain $ARGUMENTS' })],
      files: [],
      skills: [],
      mcp_prompts: [mcpPrompt(), mcpPrompt({ command: 'explain', server: 'other', name: 'explain' })],
    };
    const commands = buildDesktopCommands(menu);
    const mcpCommands = commands.filter((entry) => entry.mcp);
    expect(mcpCommands).toHaveLength(1);
    expect(mcpCommands[0]?.name).toBe('demo:review');
    expect(mcpCommands[0]?.builtin).toBe(false);
    expect(mcpCommands[0]?.template).toBeNull();
    expect(mcpCommands[0]?.hint).toBe('<topic> [style]');
    expect(mcpCommands[0]?.mcp?.server).toBe('demo');
    // A custom command with the same name keeps precedence over the prompt row.
    expect(commands.find((entry) => entry.name === 'explain')?.mcp).toBeUndefined();
    // Search matches the namespaced command name and description.
    expect(filterCommands(commands, 'demo').map((entry) => entry.name)).toContain('demo:review');
    expect(filterCommands(commands, 'review a topic').map((entry) => entry.name)).toEqual([
      'demo:review',
    ]);
  });

  it('adds nothing for servers without prompts or when the host menu is unavailable', () => {
    expect(buildDesktopCommands(null).some((entry) => entry.mcp)).toBe(false);
    expect(
      buildDesktopCommands({ commands: [], files: [], skills: [], mcp_prompts: [] }).some(
        (entry) => entry.mcp,
      ),
    ).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// T65: @agents group, agent filtering and mention removal
// ---------------------------------------------------------------------------

const MENTION_AGENTS: AgentOption[] = [
  {
    name: 'coach',
    description: 'Coaches replies with a custom prompt',
    scope: 'project',
    mode: 'primary',
    model: null,
    tools: 'Only: read, glob',
  },
  {
    name: 'reviewer',
    description: 'Reviews diffs and reports findings',
    scope: 'global',
    mode: 'all',
    model: 'claude-sonnet-4-5',
    tools: 'Only: read, glob, grep',
  },
  {
    name: 'helper',
    description: 'General helper agent',
    scope: 'project',
    mode: 'all',
    model: null,
    tools: 'Only: read',
  },
];

describe('@agents mention helpers (T65)', () => {
  it('puts Agents between Skills and Sessions and keeps flat keyboard indexes right', () => {
    const items = buildMentionItems(
      MENTION_FILES,
      SKILLS,
      MENTION_SESSIONS,
      '',
      { skills: 2, agents: 3, sessions: 2, files: 2 },
      MENTION_AGENTS,
    );
    expect(items.map((item) => item.kind)).toEqual([
      'skill',
      'skill',
      'agent',
      'agent',
      'agent',
      'session',
      'session',
      'file',
      'file',
    ]);
    const groups = groupMentionItems(items);
    expect(groups.map((group) => [group.kind, group.label, group.start, group.items.length])).toEqual([
      ['skill', 'Skills', 0, 2],
      ['agent', 'Agents', 2, 3],
      ['session', 'Sessions', 5, 2],
      ['file', 'Files', 7, 2],
    ]);
    // A skill-less workspace still renders Agents before Sessions/Files.
    const noSkills = groupMentionItems(
      buildMentionItems(MENTION_FILES, [], MENTION_SESSIONS, '', {}, MENTION_AGENTS),
    );
    expect(noSkills.map((group) => [group.kind, group.start])).toEqual([
      ['agent', 0],
      ['session', 3],
      ['file', 6],
    ]);
  });

  it('filters agents by name and description, keeps host order on empty queries and caps', () => {
    expect(filterAgents(MENTION_AGENTS, '')).toEqual(MENTION_AGENTS);
    expect(filterAgents(MENTION_AGENTS, 'coach').map((agent) => agent.name)).toEqual(['coach']);
    expect(filterAgents(MENTION_AGENTS, 'review').map((agent) => agent.name)).toEqual(['reviewer']);
    // Description fallback finds an agent by what it does.
    expect(filterAgents(MENTION_AGENTS, 'helper agent').map((agent) => agent.name)).toEqual([
      'helper',
    ]);
    expect(filterAgents(MENTION_AGENTS, 'nothing-matches')).toEqual([]);
    expect(filterAgents(MENTION_AGENTS, '', 2).map((agent) => agent.name)).toEqual([
      'coach',
      'reviewer',
    ]);
    expect(filterAgents(MENTION_AGENTS, '', 0)).toEqual([]);
    // An @ query that only matches an agent returns the Agents group alone.
    const items = buildMentionItems(
      MENTION_FILES,
      SKILLS,
      MENTION_SESSIONS,
      'coach',
      {},
      MENTION_AGENTS,
    );
    expect(items.map((item) => item.kind)).toEqual(['agent']);
    expect(items[0]).toEqual({ kind: 'agent', agent: MENTION_AGENTS[0] });
    expect(MAX_AGENT_ITEMS).toBe(6);
  });

  it('names Agents in the empty state when custom primary agents exist', () => {
    expect(mentionEmptyLabel([], [], [])).toBe(MENTION_EMPTY_LABEL_FILES_ONLY);
    expect(mentionEmptyLabel(SKILLS, [])).toBe(MENTION_EMPTY_LABEL_SKILLS);
    expect(mentionEmptyLabel([], MENTION_SESSIONS)).toBe(MENTION_EMPTY_LABEL_SESSIONS);
    expect(mentionEmptyLabel(SKILLS, MENTION_SESSIONS)).toBe(MENTION_EMPTY_LABEL);
    expect(mentionEmptyLabel([], [], MENTION_AGENTS)).toBe('No matching files or agents');
    expect(mentionEmptyLabel(SKILLS, [], MENTION_AGENTS)).toBe(
      'No matching files, skills, or agents',
    );
    expect(mentionEmptyLabel([], MENTION_SESSIONS, MENTION_AGENTS)).toBe(
      'No matching files, agents, or sessions',
    );
    expect(mentionEmptyLabel(SKILLS, MENTION_SESSIONS, MENTION_AGENTS)).toBe(
      'No matching files, skills, agents, or sessions',
    );
  });

  it('removes the typed @query without inserting a token when an agent is selected', () => {
    // `@co` at the end → the draft becomes clean (no stray @co, no token).
    expect(removeMention('explain @co', { start: 8, end: 11 })).toEqual({
      value: 'explain',
      caret: 7,
    });
    // Text after the caret is preserved; doubled junction space collapses.
    expect(removeMention('hello @co world', { start: 6, end: 9 })).toEqual({
      value: 'hello world',
      caret: 6,
    });
    // Query at the very start leaves no leading space.
    expect(removeMention('@co hello', { start: 0, end: 3 })).toEqual({
      value: 'hello',
      caret: 0,
    });
    // The trigger disappears, so no popup reopens on the cleaned draft.
    expect(detectComposerTrigger('explain', 7)).toBeNull();
    // Unlike applyMention (which inserts `@token `), no `@` token survives.
    expect(removeMention('@co', { start: 0, end: 3 }).value).not.toContain('@');
  });
});
