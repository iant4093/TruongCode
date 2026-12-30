// T79 pure helper tests: custom-command editor validation mirroring the Rust
// host, list formatting, slash-draft matching (`/name args`) and template
// expansion (`$ARGUMENTS`, `$1..$N`, append fallback, single-pass).
import { describe, expect, it } from 'vitest';
import type {
  ComposerCommand,
  ComposerMenu,
  CustomAgentSetting,
  CustomCommandSetting,
  ModelDto,
} from '../contract';
import {
  COMMAND_AGENT_MAX_CHARS,
  COMMAND_ARGUMENT_HINT_MAX_CHARS,
  COMMAND_BODY_MAX_BYTES,
  COMMAND_DESCRIPTION_MAX_CHARS,
  COMMAND_MODEL_MAX_CHARS,
  COMMAND_NAME_MAX_CHARS,
  RESERVED_COMMAND_NAMES,
  cleanCommandOverrides,
  commandAgentFormatError,
  commandAgentIssue,
  commandAgentOptions,
  commandModelFormatError,
  commandEffortOptions,
  commandModelSelection,
  commandModelGroups,
  commandModelIssue,
  commandModelLabel,
  commandOverridesForMatch,
  commandOverrideSummary,
  hasCommandOverrides,
  commandBodyByteLength,
  commandNameFormatError,
  customCommandCompletion,
  customCommandIssue,
  SelectedCommands,
  customCommandDescription,
  customCommandEditable,
  customCommandFormFromSetting,
  customCommandFormHasErrors,
  customCommandInputFromForm,
  customCommandPreview,
  customCommandScopeLabel,
  customCommandTemplateUsesArguments,
  emptyCustomCommandForm,
  expandCustomCommandTemplate,
  isReservedCommandName,
  matchCustomCommandDraft,
  mayMatchCustomCommand,
  validCommandListing,
  validateCommandArgumentHint,
  validateCommandBody,
  validateCommandDescription,
  validateCommandName,
  validateCustomCommandForm,
  type CustomCommandFormState,
} from '../lib/commands';
import { buildDesktopCommands } from '../lib/composer';
import { session } from './fixtures';

function setting(overrides: Partial<CustomCommandSetting> = {}): CustomCommandSetting {
  return {
    name: 'review2',
    description: 'Review with the checklist',
    argument_hint: '<focus>',
    template: 'Review this carefully: $ARGUMENTS',
    scope: 'project',
    path: '/work/.opencode/commands/review2.md',
    overrides_global: false,
    shadowed: false,
    extra_fields: [],
    ...overrides,
  };
}

function composerCommand(overrides: Partial<ComposerCommand> = {}): ComposerCommand {
  return {
    name: 'review2',
    description: 'Review with the checklist',
    hint: '<focus>',
    template: 'Review this carefully: $ARGUMENTS',
    builtin: false,
    ...overrides,
  };
}

function commandForm(overrides: Partial<CustomCommandFormState> = {}): CustomCommandFormState {
  return { ...emptyCustomCommandForm(), ...overrides };
}

describe('custom command validation (T79)', () => {
  it('reserves exactly the TUI + desktop built-in slash commands and rejects them for save', () => {
    expect([...RESERVED_COMMAND_NAMES].sort()).toEqual(
      [
        'btw',
        'build',
        'clear',
        'compact',
        'export',
        'fork',
        'goal',
        'import',
        'init',
        'mcp',
        'model',
        'new',
        'open',
        'plan',
        'redo',
        'reload',
        'rename',
        'review',
        'sessions',
        'settings',
        'side',
        'terminal',
        'todos',
        'undo',
      ].sort(),
    );
    expect(RESERVED_COMMAND_NAMES).toHaveLength(24);
    for (const name of RESERVED_COMMAND_NAMES) {
      expect(isReservedCommandName(name)).toBe(true);
      const error = validateCommandName(name);
      expect(error).toContain('built-in command');
      expect(error).toContain(`/${name}`);
      // Delete uses format-only validation, so a pre-existing reserved file
      // can still be removed.
      expect(commandNameFormatError(name)).toBeNull();
    }
    expect(isReservedCommandName('review2')).toBe(false);
    expect(validateCommandName('review2')).toBeNull();
  });

  it.each(['btw', 'side', 'goal', 'todos'])('protects /%s from template saves and preserves its legacy row', (name) => {
    const legacy = setting({ name, path: '/work/.opencode/commands/' + name + '.md' });
    expect(customCommandEditable(legacy)).toBe(false);
    expect(commandNameFormatError(name)).toBeNull();
    expect(validateCustomCommandForm(commandForm({ name })).name).toContain('/' + name);
    expect(validateCommandName(name + '-helper')).toBeNull();
  });

  it('accepts slug names and rejects invalid, path-like, overlong and Windows device names', () => {
    for (const valid of ['a', 'review2', 'code-review', 'test_1', 'a1-b2_c3', 'x'.repeat(COMMAND_NAME_MAX_CHARS)]) {
      expect(validateCommandName(valid)).toBeNull();
    }
    for (const invalid of [
      '',
      'Review',
      'a b',
      '../escape',
      'a/b',
      'a\\b',
      'a.b',
      '-leading',
      '_leading',
      'émoji',
      '..',
      '.',
      'x'.repeat(COMMAND_NAME_MAX_CHARS + 1),
    ]) {
      const error = validateCommandName(invalid);
      expect(error, invalid).not.toBeNull();
      expect(error).toMatch(/valid command name|Enter a command name|at most 32/);
    }
    expect(validateCommandName('x'.repeat(COMMAND_NAME_MAX_CHARS + 1))).toContain('at most 32');
    for (const device of ['con', 'prn', 'aux', 'nul', 'com1', 'lpt9']) {
      expect(validateCommandName(device)).toContain('Windows');
    }
    expect(validateCommandName('console')).toBeNull();
    // Whitespace around a valid name is trimmed by the form but a leading space
    // on the raw value itself is rejected as a format error.
    expect(validateCommandName(' review2')).toBeNull();
  });

  it('descriptions are required, one line and at most 200 characters', () => {
    expect(validateCommandDescription('Review a change')).toBeNull();
    expect(validateCommandDescription('   ')).toContain('Enter a short description');
    expect(validateCommandDescription('')).toContain('Enter a short description');
    expect(validateCommandDescription('x'.repeat(COMMAND_DESCRIPTION_MAX_CHARS))).toBeNull();
    const tooLong = validateCommandDescription('x'.repeat(COMMAND_DESCRIPTION_MAX_CHARS + 1));
    expect(tooLong).toContain('200 characters');
    expect(tooLong).toContain('201');
    expect(validateCommandDescription('line one\nline two')).toContain('single line');
    expect(validateCommandDescription('tab\there')).toContain('single line');
  });

  it('argument hints are optional one-line values up to 120 characters', () => {
    expect(validateCommandArgumentHint('')).toBeNull();
    expect(validateCommandArgumentHint('   ')).toBeNull();
    expect(validateCommandArgumentHint('<file> [focus]')).toBeNull();
    expect(validateCommandArgumentHint('h'.repeat(COMMAND_ARGUMENT_HINT_MAX_CHARS))).toBeNull();
    expect(validateCommandArgumentHint('h'.repeat(COMMAND_ARGUMENT_HINT_MAX_CHARS + 1))).toContain('120');
    expect(validateCommandArgumentHint('a\nb')).toContain('single line');
  });

  it('template bodies are required, ≤16 KiB (UTF-8 bytes) and NUL-free', () => {
    expect(validateCommandBody('Do the thing: $ARGUMENTS')).toBeNull();
    expect(validateCommandBody('')).toContain('Enter the prompt template');
    expect(validateCommandBody('  \n ')).toContain('Enter the prompt template');
    expect(validateCommandBody('a\u0000b')).toContain('NUL');
    expect(validateCommandBody('b'.repeat(COMMAND_BODY_MAX_BYTES))).toBeNull();
    const oversized = validateCommandBody('b'.repeat(COMMAND_BODY_MAX_BYTES + 1));
    expect(oversized).toContain('16 KiB');
    // Multi-byte characters count by UTF-8 bytes, matching the Rust host.
    expect(commandBodyByteLength('é')).toBe(2);
    expect(validateCommandBody('é'.repeat(COMMAND_BODY_MAX_BYTES / 2 + 1))).toContain('16 KiB');
  });

  it('form validation reports per-field errors and conversion trims the wire input', () => {
    const empty = emptyCustomCommandForm();
    expect(empty.scope).toBe('project');
    const errors = validateCustomCommandForm(empty);
    expect(customCommandFormHasErrors(errors)).toBe(true);
    expect(Object.keys(errors).sort()).toEqual(
      ['body', 'description', 'name'].sort(),
    );
    expect(errors.name).toContain('Enter a command name');
    expect(errors.description).toContain('description');
    expect(errors.body).toContain('prompt template');
    expect(errors.argumentHint).toBeUndefined();

    const valid = commandForm({
      name: '  review2 ',
      description: '  Review it  ',
      argumentHint: '  <focus>  ',
      body: '  Review $ARGUMENTS  ',
      scope: 'global' as const,
    });
    expect(customCommandFormHasErrors(validateCustomCommandForm(valid))).toBe(false);
    expect(customCommandInputFromForm(valid)).toEqual({
      name: 'review2',
      description: 'Review it',
      argument_hint: '<focus>',
      agent: null,
      model: null,
      subtask: false,
      body: 'Review $ARGUMENTS',
      scope: 'global',
    });
    expect(
      customCommandInputFromForm({ ...valid, argumentHint: '   ' }).argument_hint,
    ).toBeNull();

    // Reserved and invalid names surface as the name field error only.
    expect(validateCustomCommandForm({ ...valid, name: 'review' }).name).toContain('built-in');
    expect(validateCustomCommandForm({ ...valid, name: 'Bad Name' }).name).toContain('not a valid');

    // A long multi-line hint is a field error, not a crash.
    expect(validateCustomCommandForm({ ...valid, argumentHint: 'a\nb' }).argumentHint).toContain(
      'single line',
    );
  });
});

describe('custom command list helpers (T79)', () => {
  it('prefills the editor from an existing row and gives new commands the project scope', () => {
    expect(customCommandFormFromSetting(null)).toEqual({
      name: '',
      description: '',
      argumentHint: '',
      agent: '',
      model: '',
      subtask: false,
      body: '',
      scope: 'project',
    });
    expect(
      customCommandFormFromSetting(
        setting({ description: null, argument_hint: null, scope: 'global', template: 'Body' }),
      ),
    ).toEqual({
      name: 'review2',
      description: '',
      argumentHint: '',
      agent: '',
      model: '',
      subtask: false,
      body: 'Body',
      scope: 'global',
    });
  });

  it('formats descriptions, previews, scope labels and editability', () => {
    expect(customCommandDescription(setting())).toBe('Review with the checklist');
    expect(customCommandDescription(setting({ description: null }))).toContain('No description');
    expect(customCommandDescription(setting({ description: '   ' }))).toContain('No description');
    expect(customCommandScopeLabel('project')).toBe('Project');
    expect(customCommandScopeLabel('global')).toBe('Global');

    expect(customCommandPreview('  Review\n\nthis   change: $ARGUMENTS  ')).toBe(
      'Review this change: $ARGUMENTS',
    );
    const long = customCommandPreview('a'.repeat(200), 40);
    expect(long).toHaveLength(40);
    expect(long.endsWith('…')).toBe(true);

    expect(customCommandTemplateUsesArguments('Explain $ARGUMENTS')).toBe(true);
    expect(customCommandTemplateUsesArguments('Compare $1 with $2')).toBe(true);
    expect(customCommandTemplateUsesArguments('$0 / $01')).toBe(false);
    expect(customCommandTemplateUsesArguments('Plain template')).toBe(false);
    expect(customCommandTemplateUsesArguments('$ARGUMENTS_SUFFIX')).toBe(true);

    expect(customCommandEditable(setting())).toBe(true);
    expect(customCommandEditable(setting({ name: 'review' }))).toBe(false);
    expect(customCommandEditable(setting({ name: 'Bad Name' }))).toBe(false);
  });
});

describe('custom command template expansion (T79)', () => {
  it('keeps literal quotation marks and apostrophes inside template arguments', () => {
    for (const [input, expected] of [
      ["don't change the user's report", "don't|change the user's report"],
      ["O'Brien src/app.ts", "O'Brien|src/app.ts"],
      ["'two words' \"three more\" [Image 12]", 'two words|three more [Image 12]'],
      ["\"Ada's file\" [Image 1]", "Ada's file|[Image 1]"],
      ["x'y'z a\"b c\"d", "x'y'z|a\"b c\"d"],
      ["'x'y z", "'x'y|z"],
      ['"unfinished phrase', '"unfinished|phrase'],
      ["'alpha\nbeta' gamma", 'alpha\nbeta|gamma'],
      ['"" end', '|end'],
      ['🐈.rs\ufeffit’s', '🐈.rs|it’s'],
    ] as const) {
      expect(expandCustomCommandTemplate('$1|$2', input), input).toBe(expected);
    }
    expect(expandCustomCommandTemplate('$1|$2|$ARGUMENTS', "don't '$2 literal'")).toBe(
      "don't|$2 literal|don't '$2 literal'",
    );
  });

  it('replaces every $ARGUMENTS occurrence with the typed text', () => {
    expect(expandCustomCommandTemplate('Review: $ARGUMENTS', 'the diff')).toBe('Review: the diff');
    expect(expandCustomCommandTemplate('$ARGUMENTS then $ARGUMENTS', 'x')).toBe('x then x');
    expect(expandCustomCommandTemplate('Review: $ARGUMENTS', '  hello world  ')).toBe(
      'Review: hello world',
    );
    // No args: the placeholder disappears literally (OpenCode replaceAll rule).
    expect(expandCustomCommandTemplate('Review: $ARGUMENTS', '')).toBe('Review:');
    expect(expandCustomCommandTemplate('  Trim me  ', '')).toBe('Trim me');
  });

  it('uses the original UTF-16 positions for repeated links and keeps raw template arguments literal', () => {
    const left = '资料/🦀 API  $2.txt#15-18';
    const right = 'src/Update [Image  3].rs';
    const raw = '🚲  @' + left + '\t@' + right + '\n@' + left + '  "two  words"  tail';
    const draft = '/compare \n\t' + raw + ' \t';
    const file = { media_type: 'text/plain' as const, size: 0, data: '' };
    const source = { draft, pendingAttachments: [
      { ...file, id: 'b', name: right, mentions: [{ start: draft.indexOf('@' + right), label: right }] },
      { ...file, id: 'a', name: left, mentions: [
        { start: draft.lastIndexOf('@' + left), label: left }, { start: draft.indexOf('@' + left), label: left },
      ] },
    ] };
    expect(expandCustomCommandTemplate('$3|$1|$2|$4|$2|$ARGUMENTS', raw, source))
      .toBe('@' + right + '|🚲|@' + left + '|@' + left + ' two  words tail|@' + left + '|' + raw);
    expect(expandCustomCommandTemplate('Read $ARGUMENTS', raw, source)).toBe('Read ' + raw);
    expect(expandCustomCommandTemplate('Read', raw, source)).toBe('Read\n\n' + raw);
  });

  it('groups only intact picked instances of the same text and ignores stale marks', () => {
    const label = 'Report Notes.rs';
    const raw = '@Report Notes.rs @Report Notes.rs tail';
    const draft = '/compare ' + raw;
    const linked = { id: 'a', media_type: 'text/plain' as const, name: label, size: 0, data: '',
      mentions: [{ start: draft.lastIndexOf('@'), label }] };
    const template = '$1|$2|$3|$4';
    expect(expandCustomCommandTemplate(template, raw, { draft, pendingAttachments: [linked] }))
      .toBe('@Report|Notes.rs|@Report Notes.rs|tail');
    for (const source of [
      { draft, pendingAttachments: [] },
      { draft: '/other ' + raw, pendingAttachments: [linked] },
      { draft, pendingAttachments: [{ ...linked, mentions: [{ start: draft.lastIndexOf('@'), label: 'Report Note' }] }] },
    ]) {
      expect(expandCustomCommandTemplate(template, raw, source)).toBe('@Report|Notes.rs|@Report|Notes.rs tail');
    }
  });

  it('substitutes positional $1..$N with quoted arguments kept whole and missing ones empty', () => {
    expect(expandCustomCommandTemplate('Compare $1 with $2', 'alpha "two words"')).toBe(
      'Compare alpha with two words',
    );
    expect(expandCustomCommandTemplate('Compare $1 with $2', 'alpha "two words" extra')).toBe(
      'Compare alpha with two words extra',
    );
    expect(expandCustomCommandTemplate('First: $1 / missing: $2 / again: $1', 'only')).toBe(
      'First: only / missing:  / again: only',
    );
    expect(expandCustomCommandTemplate('$10 of $1', 'a b c')).toBe('of a');
    expect(expandCustomCommandTemplate("Quotes: $1 | $2", `'single quoted' "double quoted"`)).toBe(
      'Quotes: single quoted | double quoted',
    );
  });

  it('collects the tail at the highest numbered placeholder wherever it occurs', () => {
    expect(expandCustomCommandTemplate('$1 | $2', '\ufeffone\ufefftwo\u0085three\u00a0four')).toBe(
      'one | two\u0085three four',
    );
    expect(expandCustomCommandTemplate('$3 | $1 | $3', `one two "three  words"\n\t'four five' six`)).toBe(
      'three  words four five six | one | three  words four five six',
    );
    expect(expandCustomCommandTemplate('$10 / $2', '1 2 3 4 5 6 7 8 9 10 11')).toBe('10 11 / 2');
    expect(expandCustomCommandTemplate('$1 / $ARGUMENTS', "  'one two'  [Image 1]  $2  ")).toBe(
      "one two [Image 1] $2 / 'one two'  [Image 1]  $2",
    );
    expect(expandCustomCommandTemplate('$1', 'literal !`echo hi` $ARGUMENTS')).toBe(
      'literal !`echo hi` $ARGUMENTS',
    );
  });

  it('leaves zero-prefixed positions literal and skips missing or oversized positions', () => {
    expect(expandCustomCommandTemplate('$0 / $01', 'one two')).toBe('$0 / $01\n\none two');
    expect(expandCustomCommandTemplate('$0 / $01 / $1', 'one two')).toBe('$0 / $01 / one two');
    expect(expandCustomCommandTemplate('$1[$999999999999999999999999]', 'one two')).toBe('one[]');
  });

  it('appends arguments after a blank line when the template has no placeholder', () => {
    expect(expandCustomCommandTemplate('Summarize the standup.', 'extra notes')).toBe(
      'Summarize the standup.\n\nextra notes',
    );
    expect(expandCustomCommandTemplate('Summarize the standup.', '')).toBe(
      'Summarize the standup.',
    );
    expect(expandCustomCommandTemplate('Plain body', '  one  ')).toBe('Plain body\n\none');
  });

  it('is single-pass (inserted arguments are never re-expanded) and leaves shell-like text alone', () => {
    expect(expandCustomCommandTemplate('Args: $ARGUMENTS', 'literal $1 and $ARGUMENTS')).toBe(
      'Args: literal $1 and $ARGUMENTS',
    );
    expect(expandCustomCommandTemplate('$1 / $2', '$2 $1')).toBe('$2 / $1');
    // `!`cmd`` is plain text: no shell interpolation is performed.
    expect(expandCustomCommandTemplate('Run !`rm -rf /` for $ARGUMENTS', 'me')).toBe(
      'Run !`rm -rf /` for me',
    );
  });

  it('matches only leading custom slash commands from the live composer menu', () => {
    const commands: ComposerCommand[] = [
      composerCommand({ name: 'review', builtin: true, template: null }),
      composerCommand({ name: 'mcp', builtin: true, template: null }),
      composerCommand({ name: 'demo:review', builtin: false, template: null, mcp: { connection: 'first-client', command: 'demo:review', server: 'demo', name: 'review', title: null, description: 'MCP', arguments: [], hint: null } }),
      composerCommand({ name: 'review2' }),
      composerCommand({ name: 'standup', template: 'Summarize today.\n\n$ARGUMENTS' }),
    ];
    expect(matchCustomCommandDraft('/review2', commands)).toEqual({
      name: 'review2',
      template: 'Review this carefully: $ARGUMENTS',
      argsText: '',
      agent: null,
      model: null,
      subtask: false,
      title: 'Review with the checklist',
    });
    expect(matchCustomCommandDraft('/review2   hello world  ', commands)).toEqual({
      name: 'review2',
      template: 'Review this carefully: $ARGUMENTS',
      argsText: 'hello world',
      agent: null,
      model: null,
      subtask: false,
      title: 'Review with the checklist',
    });
    expect(matchCustomCommandDraft('/review2 line one\nline two', commands)?.argsText).toBe(
      'line one\nline two',
    );
    expect(matchCustomCommandDraft('/standup', commands)).toMatchObject({ name: 'standup' });
    // Built-ins, MCP prompt names, unknown names, partial prefixes and ordinary
    // prose are left to the existing send path unchanged.
    expect(matchCustomCommandDraft('/review', commands)).toBeNull();
    expect(matchCustomCommandDraft('/mcp', commands)).toBeNull();
    expect(matchCustomCommandDraft('/demo:review topic', commands)).toBeNull();
    expect(matchCustomCommandDraft('/review2x hello', commands)).toBeNull();
    expect(matchCustomCommandDraft('/unknown hello', commands)).toBeNull();
    expect(matchCustomCommandDraft(' /review2 hello', commands)).toBeNull();
    expect(matchCustomCommandDraft('please /review2 hello', commands)).toBeNull();
    expect(matchCustomCommandDraft('/Review2 hello', commands)).toBeNull();
    expect(matchCustomCommandDraft('/review2/hello', commands)).toBeNull();
    expect(matchCustomCommandDraft('', commands)).toBeNull();
    // No menu loaded yet: nothing expands.
    expect(matchCustomCommandDraft('/review2 hello', [])).toBeNull();
  });

  it('a custom command saved into the menu expands through buildDesktopCommands without touching T69 built-ins', () => {
    const menu: ComposerMenu = {
      commands: [
        { name: 'plan', description: 'Plan', hint: null, template: null, builtin: true },
        { name: 'build', description: 'Build', hint: null, template: null, builtin: true },
        { name: 'compact', description: 'Compact', hint: null, template: null, builtin: true },
        { name: 'clear', description: 'Clear', hint: null, template: null, builtin: true },
        { name: 'sessions', description: 'Sessions', hint: null, template: null, builtin: true },
        {
          name: 'review2',
          description: 'Review with the checklist',
          hint: '<focus>',
          template: 'Review this carefully: $ARGUMENTS',
          builtin: false,
        },
        {
          name: 'standup',
          description: 'Standup summary',
          hint: null,
          template: 'Summarize today.',
          builtin: false,
        },
      ],
      files: [],
      skills: [],
      mcp_prompts: [],
    };
    const commands = buildDesktopCommands(menu);
    // All desktop built-ins remain, with the custom commands after.
    expect(commands.filter((command) => command.builtin).map((command) => command.name)).toEqual([
      'compact', 'undo', 'redo', 'new', 'review', 'init', 'settings', 'secret', 'connect',
      'model', 'agent', 'rename', 'export', 'import', 'open', 'fork', 'cd', 'terminal',
      'mcp', 'todos', 'goal', 'reload', 'btw',
    ]);
    expect(commands.map((command) => command.name)).toContain('agent');
    expect(commands.map((command) => command.name)).toContain('secret');
    expect(commands.map((command) => command.name)).toContain('connect');
    expect(commands.map((command) => command.name)).toContain('cd');
    expect(commands.map((command) => command.name)).toContain('terminal');
    expect(commands.map((command) => command.name)).toContain('mcp');
    expect(commands.map((command) => command.name)).toContain('reload');
    expect(commands.map((command) => command.name)).toContain('btw');
    expect(commands.slice(-2).map((command) => command.name)).toEqual(['review2', 'standup']);

    const match = matchCustomCommandDraft('/review2 focus on parser', commands);
    expect(match).not.toBeNull();
    expect(expandCustomCommandTemplate(match?.template ?? '', match?.argsText ?? '')).toBe(
      'Review this carefully: focus on parser',
    );
    expect(expandCustomCommandTemplate('/standup extra', '')).not.toBe('');
    const standup = matchCustomCommandDraft('/standup extra notes', commands);
    expect(expandCustomCommandTemplate(standup?.template ?? '', standup?.argsText ?? '')).toBe(
      'Summarize today.\n\nextra notes',
    );
  });
});

// ---------------------------------------------------------------------------
// T91 — `agent`, `model` and `subtask` command execution fields
// ---------------------------------------------------------------------------

function modelDto(id: string, provider: string): ModelDto {
  return {
    id,
    provider,
    context_window: 200_000,
    max_output: 16_384,
    supports_thinking: false,
    supports_caching: false,
    reasoning_variants: [],
    input_cost_per_mtok: 0,
    output_cost_per_mtok: 0,
  };
}

const t91Models: ModelDto[] = [
  modelDto('muse-ember-1.1', 'muse'),
  modelDto('test-model', 'anthropic'),
  modelDto('cheap-model', 'anthropic'),
];

const t91Agents: Pick<CustomAgentSetting, 'name' | 'mode' | 'description' | 'scope'>[] = [
  { name: 'coach', mode: 'primary', description: 'Coach agent', scope: 'project' },
  { name: 'helper', mode: 'subagent', description: 'Helper', scope: 'global' },
  { name: 'reviewer', mode: 'all', description: 'Reviewer', scope: 'project' },
];

describe('custom command execution validation (T91)', () => {
  it('validates agent and model formats and caps like the host', () => {
    expect(commandAgentFormatError('')).toBeNull();
    expect(commandAgentFormatError('reviewer2')).toBeNull();
    expect(commandAgentFormatError('build')).toBeNull();
    expect(commandAgentFormatError('Not A Slug')).toContain('not a valid agent name');
    expect(commandAgentFormatError('Upper')).toContain('not a valid agent name');
    expect(commandAgentFormatError('a'.repeat(COMMAND_AGENT_MAX_CHARS + 1))).toContain(
      'at most 32 characters',
    );
    expect(commandModelFormatError('')).toBeNull();
    expect(commandModelFormatError('muse-ember-1.1')).toBeNull();
    expect(commandModelFormatError('nvidia/nemotron:free')).toBeNull();
    expect(commandModelFormatError('~z-ai/glm-latest:free')).toBeNull();
    expect(commandModelFormatError('two words')).toContain('cannot contain spaces');
    expect(commandModelFormatError('line\nbreak')).toContain('cannot contain spaces');
    expect(commandModelFormatError('m'.repeat(COMMAND_MODEL_MAX_CHARS + 1))).toContain(
      '128 characters or fewer',
    );
  });

  it('resolves agent names against built-ins, loaded agents and the subtask flag', () => {
    // Empty = Default / session agent.
    expect(commandAgentIssue('', false, t91Agents)).toBeNull();
    expect(commandAgentIssue(null, true, t91Agents)).toBeNull();
    // Built-in main-turn agents.
    expect(commandAgentIssue('build', false, t91Agents)).toBeNull();
    expect(commandAgentIssue('plan', false, t91Agents)).toBeNull();
    // Subagent-only built-ins only with subtask.
    expect(commandAgentIssue('explore', false, t91Agents)).toContain('subagent-only');
    expect(commandAgentIssue('general', false, t91Agents)).toContain('subagent-only');
    expect(commandAgentIssue('explore', true, t91Agents)).toBeNull();
    expect(commandAgentIssue('general', true, t91Agents)).toBeNull();
    // plan cannot run as a subtask.
    expect(commandAgentIssue('plan', true, t91Agents)).toContain('cannot run as a subtask');
    // Custom agents: primary + all for main turns; subagent-only only for subtasks.
    expect(commandAgentIssue('coach', false, t91Agents)).toBeNull();
    expect(commandAgentIssue('reviewer', false, t91Agents)).toBeNull();
    expect(commandAgentIssue('helper', false, t91Agents)).toContain('subagent-only');
    expect(commandAgentIssue('helper', true, t91Agents)).toBeNull();
    expect(commandAgentIssue('coach', true, t91Agents)).toBeNull();
    // Unknown / invalid.
    expect(commandAgentIssue('ghost', false, t91Agents)).toContain('not loaded');
    expect(commandAgentIssue('Bad Name', false, t91Agents)).toContain('not a valid agent');
    expect(commandModelIssue('muse-ember-1.1', t91Models)).toBeNull();
    expect(commandModelIssue('', t91Models)).toBeNull();
    expect(commandModelIssue('ghost-model', t91Models)).toContain('not in the current catalog');
    expect(commandModelIssue('two words', t91Models)).toContain('cannot contain spaces');
  });

  it('resolves qualified command effort names and literal slash or hash IDs in host order', () => {
    const model: ModelDto = {
      ...modelDto('base', 'primary'),
      reasoning_variants: [{ id: 'xhigh', label: 'XHigh' }, { id: 'persistent', label: 'Persistent' }],
    };
    const route = 'primary/base#X_HIGH';
    const literal = modelDto('primary/base#X_HIGH', 'shadow');
    expect(commandModelSelection(route, [model])).toMatchObject({
      model, route: 'primary/base', variant: { id: 'xhigh' },
    });
    expect(commandModelSelection(route, [model, literal])).toMatchObject({ model: literal, variant: null });
    expect(commandModelLabel([model], route)).toContain('XHigh');
    expect(commandModelIssue('primary/base#default', [model])).toBeNull();
    expect(commandModelIssue('unknown/base', [model])).toContain('not in the current catalog');
    expect(commandModelIssue('base', [model, model])).toContain('Duplicate');
    expect(commandModelSelection('primary/base', [model, modelDto('base', 'other')])).toBeNull();
    for (const id of ['#', '#low', '#persistent', '#DEFAULT', '#bad#extra']) {
      expect(commandModelIssue('base' + id, [model])).toContain('Unsupported');
    }
    const aliases = [model, modelDto('primary/base', 'other')];
    expect(commandModelSelection('primary/base', aliases)?.model.provider).toBe('other');
    expect(commandModelIssue(route, aliases)).toContain('Unsupported');
  });

  it('offers only unshadowed efforts that fit a real command model field', () => {
    const model: ModelDto = {
      ...modelDto('~nested/model', 'router'),
      reasoning_variants: [
        { id: 'high', label: 'High' }, { id: 'low', label: 'Low' },
        { id: 'persistent', label: 'Persistent' },
      ],
    };
    const models = [model, modelDto(model.id + '#high', 'other')];
    const choice = commandModelSelection(model.id, models)!;
    expect(commandEffortOptions(choice, models, model.id).map((row) => row.value)).toEqual([
      model.id, model.id + '#default', model.id + '#low',
    ]);
    const large = { ...model, id: '機'.repeat(COMMAND_MODEL_MAX_CHARS) };
    expect(commandEffortOptions(commandModelSelection(large.id, [large])!, [large], large.id)).toEqual([]);
    expect(commandModelFormatError('🚀'.repeat(COMMAND_MODEL_MAX_CHARS))).toBeNull();
    expect(commandModelFormatError('a\u0098b')).toContain('cannot contain');
  });

  it('validateCustomCommandForm rejects stale agent/model and allows valid execution fields', () => {
    const base = commandForm({
      name: 't91cmd',
      description: 'Run it',
      agent: 'coach',
      model: 'muse-ember-1.1',
      body: 'Review $ARGUMENTS',
    });
    const context = {
      agents: t91Agents,
      models: t91Models.map((model) => ({ id: model.id })),
    };
    expect(validateCustomCommandForm(base, context)).toEqual({});
    // Without context only the format/caps are validated (legacy callers).
    expect(validateCustomCommandForm(base)).toEqual({});
    // Subtask + custom subagent/explore/general are valid.
    for (const agent of ['coach', 'helper', 'explore', 'general']) {
      expect(
        validateCustomCommandForm({ ...base, agent, subtask: true }, context),
        agent,
      ).toEqual({});
    }
    // Stale values are field errors keyed to their own fields.
    const stale = validateCustomCommandForm(
      { ...base, agent: 'ghost', model: 'ghost-model' },
      context,
    );
    expect(stale.agent).toContain('not loaded');
    expect(stale.model).toContain('not in the current catalog');
    // Subagent-only without subtask and plan with subtask.
    expect(validateCustomCommandForm({ ...base, agent: 'helper' }, context).agent).toContain(
      'subagent-only',
    );
    expect(
      validateCustomCommandForm({ ...base, agent: 'plan', subtask: true }, context).agent,
    ).toContain('cannot run as a subtask');
    // Invalid format without context.
    expect(validateCustomCommandForm({ ...base, agent: 'Not A Slug' }).agent).toContain(
      'not a valid agent name',
    );
    expect(validateCustomCommandForm({ ...base, model: 'two words' }).model).toContain(
      'cannot contain spaces',
    );
  });

  it('prefills and saves the execution fields through the form conversion', () => {
    const form = customCommandFormFromSetting(
      setting({
        agent: 'coach',
        model: 'muse-ember-1.1',
        subtask: true,
        extra_fields: ['color'],
      }),
    );
    expect(form.agent).toBe('coach');
    expect(form.model).toBe('muse-ember-1.1');
    expect(form.subtask).toBe(true);
    expect(customCommandInputFromForm(form)).toEqual({
      name: 'review2',
      description: 'Review with the checklist',
      argument_hint: '<focus>',
      agent: 'coach',
      model: 'muse-ember-1.1',
      subtask: true,
      body: 'Review this carefully: $ARGUMENTS',
      scope: 'project',
    });
    // Blank execution fields are saved as null / false (no frontmatter keys).
    const blank = customCommandInputFromForm(
      commandForm({
        name: 'plain',
        description: 'Plain',
        agent: '   ',
        model: '',
        body: 'Body',
      }),
    );
    expect(blank.agent).toBeNull();
    expect(blank.model).toBeNull();
    expect(blank.subtask).toBe(false);
    // Defaults for a brand-new form.
    expect(emptyCustomCommandForm()).toMatchObject({ agent: '', model: '', subtask: false });
  });
});

describe('workspace command discovery', () => {
  it('waits for the same tokens and argument grammar used for expansion', () => {
    for (const draft of ['/inspect', '/x_', '/9-test\tone\ntwo', '/' + 'a'.repeat(32) + ' 🖊']) {
      expect(mayMatchCustomCommand(draft)).toBe(true);
    }
    for (const draft of ['prose', ' /inspect', '/UPPER', '/a.b', '/path/to/file', '//comment',
      '/-', '/' + 'a'.repeat(33), '/peer:prompt text', '/secret example', '/connect', '/cd src',
      '/goal test', '/btw hello', '/side example']) {
      expect(mayMatchCustomCommand(draft)).toBe(false);
    }
  });

  it('distinguishes a valid empty or older menu from incomplete routing data', () => {
    const row = { name: 'inspect', template: 'Check $1', hint: null, description: 'Inspect', builtin: false };
    expect(validCommandListing([])).toBe(true);
    expect(validCommandListing([row, { ...row, name: 'todos', builtin: true, template: null }])).toBe(true);
    expect(validCommandListing([{ ...row, template: null }])).toBe(false);
    for (const broken of [null, [null], [{}], [{ ...row, agent: {} }], [{ ...row, subtask: 'true' }]]) {
      expect(validCommandListing(broken as ComposerCommand[])).toBe(false);
    }
  });
});

describe('custom command completion', () => {
  it('retains invocation syntax for placeholders and execution choices only', () => {
    const plain = composerCommand({ template: 'Editable text' });
    expect(customCommandCompletion(plain)).toBeNull();
    for (const fields of [
      { template: 'Review $ARGUMENTS' }, { template: '$2 then $1' },
      { agent: 'plan' }, { model: 'local/my-model#high' }, { subtask: true },
    ]) expect(customCommandCompletion({ ...plain, ...fields })).toBe('/review2 ');
    for (const name of ['connect', 'secret', 'btw', 'side', 'goal']) {
      expect(customCommandCompletion(composerCommand({ name, subtask: true }))).toBeNull();
    }
    for (const name of ['cd', 'agent', 'rename']) {
      expect(customCommandCompletion(composerCommand({ name }))).toBeNull();
      expect(customCommandCompletion(composerCommand({ name, model: 'local' }))).toBe('/' + name + ' ');
    }
    expect(customCommandCompletion(composerCommand({ builtin: true }))).toBeNull();
    expect(customCommandCompletion(composerCommand({ template: null, model: 'target' }))).toBeNull();
  });

  it('holds a selected invocation only for the original workspace and chat generation', () => {
    const drafts = new SelectedCommands();
    const worker = composerCommand({ agent: 'explore', subtask: true });
    const original = { workspacePath: '/project', activeSessionId: 'chat', activeSession: session({ id: 'chat' }) };
    const other = { ...original, workspacePath: '/another' };
    expect(drafts.forDraft(worker, '/review2 more')).toBe(worker);
    expect(drafts.forDraft(worker, '/review20 more')).toBeUndefined();
    expect(drafts.switch(original, worker, other, '/review2 more')).toBeUndefined();
    expect(drafts.switch(other, undefined, original, '/review2 original')).toBe(worker);
    expect(drafts.switch(original, worker, other, '/review2')).toBeUndefined();
    expect(drafts.switch(other, undefined, original, 'other draft')).toBeUndefined();
    const replaced = { ...original, activeSession: { ...original.activeSession, created_at: 1 } };
    expect(drafts.switch(original, worker, replaced, '/review2 original')).toBeUndefined();
  });

  it('requires the reviewed command to remain unique with its exact template and routing', () => {
    const picked = composerCommand({ subtask: true, agent: 'explore' });
    const token = '/review2 focus';
    expect(customCommandIssue(token, picked, [{ ...picked }])).toBeUndefined();
    expect(customCommandIssue(token, undefined, [picked, picked])).toContain('Multiple');
    for (const changed of [
      [], [picked, picked], [{ ...picked, agent: 'plan' }], [{ ...picked, model: 'alt' }],
      [{ ...picked, template: 'other' }], [{ ...picked, subtask: false }], [{ ...picked, builtin: true }],
    ]) expect(customCommandIssue(token, picked, changed)).toContain('command');
  });
});

describe('custom command execution matching (T91)', () => {
  it('carries agent/model/subtask/title from the live menu and builds overrides only when set', () => {
    const commands: ComposerCommand[] = [
      composerCommand({ name: 'plain' }),
      composerCommand({
        name: 'coachcmd',
        description: 'Coach review',
        agent: 'coach',
        model: 'muse-ember-1.1',
        subtask: false,
        template: 'Coach $ARGUMENTS',
      }),
      composerCommand({
        name: 'subcmd',
        description: 'Subtask review',
        agent: 'helper',
        model: null,
        subtask: true,
        template: 'Do the subtask: $ARGUMENTS',
      }),
      composerCommand({
        name: 'planonly',
        description: 'Plan it',
        agent: 'plan',
        model: 'test-model',
        subtask: false,
        template: 'Plan $ARGUMENTS',
      }),
    ];
    const plain = matchCustomCommandDraft('/plain args', commands);
    expect(plain).not.toBeNull();
    expect(commandOverridesForMatch(plain!)).toBeNull();
    expect(hasCommandOverrides(null)).toBe(false);

    const coach = matchCustomCommandDraft('/coachcmd focus', commands)!;
    expect(coach).toMatchObject({
      name: 'coachcmd',
      argsText: 'focus',
      agent: 'coach',
      model: 'muse-ember-1.1',
      subtask: false,
      title: 'Coach review',
    });
    expect(commandOverridesForMatch(coach)).toEqual({
      agent: 'coach',
      model: 'muse-ember-1.1',
      subtask: false,
    });
    expect(hasCommandOverrides(commandOverridesForMatch(coach))).toBe(true);

    const sub = matchCustomCommandDraft('/subcmd the thing', commands)!;
    expect(sub).toMatchObject({ agent: 'helper', model: null, subtask: true });
    expect(commandOverridesForMatch(sub)).toEqual({
      agent: 'helper',
      model: null,
      subtask: true,
      title: 'Subtask review',
    });

    // Only one execution field set still yields a minimal overrides payload.
    const plan = matchCustomCommandDraft('/planonly $1', commands)!;
    expect(commandOverridesForMatch(plan)).toEqual({
      agent: 'plan',
      model: 'test-model',
      subtask: false,
    });
    // Commands without execution frontmatter keep the pre-T91 null override.
    const plainOnly = composerCommand({ name: 'legacy', description: 'Legacy', template: 'Old $ARGUMENTS' });
    expect(commandOverridesForMatch(matchCustomCommandDraft('/legacy x', [plainOnly])!)).toBeNull();
    expect(commandOverridesForMatch(matchCustomCommandDraft('/legacy x', [plainOnly])!)).toBeNull();
  });

  it('cleans persisted overrides defensively (corrupt values never change routing)', () => {
    expect(cleanCommandOverrides(null)).toBeNull();
    expect(cleanCommandOverrides('coach')).toBeNull();
    expect(cleanCommandOverrides({})).toBeNull();
    expect(cleanCommandOverrides({ agent: '', model: '', subtask: false })).toBeNull();
    expect(cleanCommandOverrides({ agent: '  coach ', model: ' muse-ember-1.1 ', subtask: false })).toEqual({
      agent: 'coach',
      model: 'muse-ember-1.1',
      subtask: false,
    });
    expect(cleanCommandOverrides({ agent: null, model: null, subtask: true, title: ' Child ' })).toEqual({
      agent: null,
      model: null,
      subtask: true,
      title: 'Child',
    });
    // Invalid shapes are dropped entirely (never partially applied).
    expect(cleanCommandOverrides({ agent: 'Not A Slug', subtask: true })).toBeNull();
    expect(cleanCommandOverrides({ model: 'two words', subtask: true })).toBeNull();
    // Non-subtask items do not keep a title.
    expect(cleanCommandOverrides({ agent: 'coach', title: 'ignored' })).toEqual({
      agent: 'coach',
      model: null,
      subtask: false,
    });
    // The queue strip summary shows the effective routing.
    expect(commandOverrideSummary(null)).toBeNull();
    expect(commandOverrideSummary({ agent: null, model: null, subtask: false })).toBeNull();
    expect(commandOverrideSummary({ agent: 'coach', model: null, subtask: false })).toBe('agent: coach');
    expect(commandOverrideSummary({ agent: 'coach', model: 'muse-ember-1.1', subtask: true })).toBe(
      'agent: coach · model: muse-ember-1.1 · subtask',
    );
    expect(commandOverrideSummary({ agent: null, model: null, subtask: true, title: 'Child' })).toBe('subtask');
  });

  it('offers Default/build/plan/custom primaries for main turns and Explore/General/subagents for subtasks', () => {
    const main = commandAgentOptions(t91Agents, false, '');
    expect(main.map((option) => option.value)).toEqual(['', 'build', 'plan', 'coach', 'reviewer']);
    expect(main[0]?.label).toContain('Default');
    expect(main.map((option) => option.value)).not.toContain('explore');
    expect(main.map((option) => option.value)).not.toContain('helper');

    const subtask = commandAgentOptions(t91Agents, true, '');
    expect(subtask.map((option) => option.value)).toEqual([
      '',
      'build',
      'explore',
      'general',
      'coach',
      'helper',
      'reviewer',
    ]);
    expect(subtask.map((option) => option.value)).not.toContain('plan');

    // A stale saved value stays visible so the user can see/fix it.
    const stale = commandAgentOptions(t91Agents, false, 'ghost');
    expect(stale.map((option) => option.value)).toContain('ghost');
    expect(stale[stale.length - 1]?.label).toContain('not available');
    // A currently subagent-only selection stays visible after unticking subtask.
    const stalePlan = commandAgentOptions(t91Agents, false, 'plan');
    expect(stalePlan.map((option) => option.value)).toContain('plan');
    const staleExplore = commandAgentOptions(t91Agents, false, 'explore');
    expect(staleExplore.map((option) => option.value)).toContain('explore');
    expect(staleExplore[staleExplore.length - 1]?.label).toContain('not available');
  });

  it('groups catalog models by provider and labels a saved model', () => {
    const groups = commandModelGroups(t91Models);
    expect(groups.map((group) => group.providerId)).toEqual(['muse', 'anthropic']);
    expect(groups.map((group) => group.providerLabel)).toEqual(['Muse', 'Anthropic']);
    expect(groups[1]?.models.map((model) => model.id)).toEqual(['test-model', 'cheap-model']);
    expect(groups[1]?.models[0]?.label).toContain('Test Model');
    expect(commandModelLabel(t91Models, 'muse-ember-1.1')).toContain('Muse /');
    expect(commandModelLabel(t91Models, 'ghost-model')).toBe('ghost-model');
    expect(commandModelLabel(t91Models, null)).toBe('');
  });
});
