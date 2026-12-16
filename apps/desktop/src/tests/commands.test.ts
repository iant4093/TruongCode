// T79 pure helper tests: custom-command editor validation mirroring the Rust
// host, list formatting, slash-draft matching (`/name args`) and template
// expansion (`$ARGUMENTS`, `$1..$N`, append fallback, single-pass).
import { describe, expect, it } from 'vitest';
import type { ComposerCommand, ComposerMenu, CustomCommandSetting } from '../contract';
import {
  COMMAND_ARGUMENT_HINT_MAX_CHARS,
  COMMAND_BODY_MAX_BYTES,
  COMMAND_DESCRIPTION_MAX_CHARS,
  COMMAND_NAME_MAX_CHARS,
  RESERVED_COMMAND_NAMES,
  commandBodyByteLength,
  commandNameFormatError,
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
  validateCommandArgumentHint,
  validateCommandBody,
  validateCommandDescription,
  validateCommandName,
  validateCustomCommandForm,
} from '../lib/commands';
import { buildDesktopCommands } from '../lib/composer';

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

describe('custom command validation (T79)', () => {
  it('reserves exactly the TUI + desktop built-in slash commands and rejects them for save', () => {
    expect([...RESERVED_COMMAND_NAMES].sort()).toEqual(
      [
        'build',
        'clear',
        'compact',
        'export',
        'fork',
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
        'terminal',
        'undo',
      ].sort(),
    );
    expect(RESERVED_COMMAND_NAMES).toHaveLength(20);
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

    const valid = {
      name: '  review2 ',
      description: '  Review it  ',
      argumentHint: '  <focus>  ',
      body: '  Review $ARGUMENTS  ',
      scope: 'global' as const,
    };
    expect(customCommandFormHasErrors(validateCustomCommandForm(valid))).toBe(false);
    expect(customCommandInputFromForm(valid)).toEqual({
      name: 'review2',
      description: 'Review it',
      argument_hint: '<focus>',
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
    expect(customCommandTemplateUsesArguments('Plain template')).toBe(false);
    expect(customCommandTemplateUsesArguments('$ARGUMENTS_SUFFIX')).toBe(true);

    expect(customCommandEditable(setting())).toBe(true);
    expect(customCommandEditable(setting({ name: 'review' }))).toBe(false);
    expect(customCommandEditable(setting({ name: 'Bad Name' }))).toBe(false);
  });
});

describe('custom command template expansion (T79)', () => {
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

  it('substitutes positional $1..$N with quoted arguments kept whole and missing ones empty', () => {
    expect(expandCustomCommandTemplate('Compare $1 with $2', 'alpha "two words" extra')).toBe(
      'Compare alpha with two words',
    );
    expect(expandCustomCommandTemplate('First: $1 / missing: $2 / again: $1', 'only')).toBe(
      'First: only / missing:  / again: only',
    );
    expect(expandCustomCommandTemplate('$10 of $1', 'a b c')).toBe('of a');
    expect(expandCustomCommandTemplate("Quotes: $1 | $2", `'single quoted' "double quoted"`)).toBe(
      'Quotes: single quoted | double quoted',
    );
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
      composerCommand({ name: 'demo:review', builtin: false, template: null, mcp: { command: 'demo:review', server: 'demo', name: 'review', title: null, description: 'MCP', arguments: [], hint: null } }),
      composerCommand({ name: 'review2' }),
      composerCommand({ name: 'standup', template: 'Summarize today.\n\n$ARGUMENTS' }),
    ];
    expect(matchCustomCommandDraft('/review2', commands)).toEqual({
      name: 'review2',
      template: 'Review this carefully: $ARGUMENTS',
      argsText: '',
    });
    expect(matchCustomCommandDraft('/review2   hello world  ', commands)).toEqual({
      name: 'review2',
      template: 'Review this carefully: $ARGUMENTS',
      argsText: 'hello world',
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
    // T69: all sixteen desktop built-ins remain, with the custom commands after.
    expect(commands.filter((command) => command.builtin)).toHaveLength(16);
    expect(commands.map((command) => command.name)).toContain('terminal');
    expect(commands.map((command) => command.name)).toContain('mcp');
    expect(commands.map((command) => command.name)).toContain('reload');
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
