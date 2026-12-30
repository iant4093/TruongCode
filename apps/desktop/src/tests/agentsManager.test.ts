// T82 — pure helpers for the custom agents manager: form state, host-mirrored
// validation (name/reserved/description/prompt bytes/model/temperature/steps/
// tools), input normalization, editability and list labels. No DOM/Tauri.
import { describe, expect, it } from 'vitest';
import type { CustomAgentRow } from '../contract';
import {
  AGENT_BODY_MAX_BYTES,
  AGENT_DESCRIPTION_MAX_CHARS,
  AGENT_MODEL_MAX_CHARS,
  AGENT_NAME_MAX_CHARS,
  AGENT_PERMISSION_ACTIONS,
  AGENT_PERMISSION_PATTERN_MAX_CHARS,
  PROJECT_AGENT_PERMISSION_HINT,
  RESERVED_AGENT_NAMES,
  agentPermissionsFromForm,
  agentPermissionsToForm,
  canonicalAgentPermissionAction,
  customAgentPermissionBadge,
  customAgentPermissionSummary,
  emptyAgentPermissionPolicies,
  agentNameFormatError,
  agentPromptByteLength,
  customAgentDeletable,
  customAgentDescription,
  customAgentEditable,
  customAgentFormFromRow,
  customAgentFormHasErrors,
  customAgentInputFromForm,
  customAgentModeHelp,
  customAgentModeLabel,
  customAgentPromptPreview,
  customAgentSamplingSummary,
  customAgentScopeLabel,
  emptyCustomAgentForm,
  isReservedAgentName,
  narrowPermissionsForProject,
  parseAgentToolList,
  validateAgentPermissionPattern,
  validateAgentPermissions,
  validateAgentDescription,
  validateAgentModel,
  validateAgentName,
  validateAgentPrompt,
  validateAgentSteps,
  validateAgentTemperature,
  validateCustomAgentForm,
  type CustomAgentFormState,
} from '../lib/agents';

const ROW: CustomAgentRow = {
  name: 'reviewer2',
  description: 'Reviews a change with the team checklist',
  scope: 'project',
  mode: 'primary',
  model: 'claude-sonnet-4-5',
  tools: 'Only: read, glob, grep',
  tools_mode: 'allow',
  tools_list: ['read', 'glob', 'grep'],
  temperature: 0.3,
  steps: 9,
  prompt: 'IPC_REVIEWER2_PROMPT\nReview carefully.',
  path: '/work/.opencode/agents/reviewer2.md',
  overrides_global: false,
  shadowed: false,
  alias: false,
  hidden: false,
  extra_fields: ['color'],
  permissions: [
    { action: 'edit', pattern: '*', effect: 'deny' },
    { action: 'shell', pattern: '*', effect: 'ask' },
    { action: 'shell', pattern: 'rm *', effect: 'deny' },
    { action: 'read', pattern: '**/*.env', effect: 'ask' },
  ],
};

function validForm(overrides: Partial<CustomAgentFormState> = {}): CustomAgentFormState {
  return {
    ...emptyCustomAgentForm(),
    name: 'reviewer2',
    description: 'Reviews a change with the team checklist',
    mode: 'primary',
    toolsMode: 'allow',
    toolsText: 'read, glob, grep',
    prompt: 'Review carefully.',
    ...overrides,
  };
}

describe('custom agent form state (T82)', () => {
  it('starts a new agent as Project + All + Inherit with no model/sampling overrides', () => {
    const form = emptyCustomAgentForm();
    expect(form).toEqual({
      name: '',
      description: '',
      mode: 'all',
      model: '',
      toolsMode: 'inherit',
      toolsText: '',
      temperature: '',
      steps: '',
      permissionPolicies: emptyAgentPermissionPolicies(),
      permissionPatterns: [],
      prompt: '',
      hidden: false,
      scope: 'project',
    });
    expect(customAgentFormFromRow(null)).toEqual(form);
  });

  it('prefills every editor field from an existing row', () => {
    const form = customAgentFormFromRow(ROW);
    expect(form).toEqual({
      name: 'reviewer2',
      description: 'Reviews a change with the team checklist',
      mode: 'primary',
      model: 'claude-sonnet-4-5',
      toolsMode: 'allow',
      toolsText: 'read, glob, grep',
      temperature: '0.3',
      steps: '9',
      permissionPolicies: {
        ...emptyAgentPermissionPolicies(),
        edit: 'deny',
        shell: 'ask',
      },
      permissionPatterns: [
        { action: 'shell', pattern: 'rm *', effect: 'deny' },
        { action: 'read', pattern: '**/*.env', effect: 'ask' },
      ],
      prompt: 'IPC_REVIEWER2_PROMPT\nReview carefully.',
      hidden: false,
      scope: 'project',
    });
    const except = customAgentFormFromRow({
      ...ROW,
      tools_mode: 'except',
      tools_list: ['write', 'bash'],
      model: null,
      temperature: null,
      steps: null,
      hidden: true,
    });
    expect(except.toolsMode).toBe('except');
    expect(except.toolsText).toBe('write, bash');
    expect(except.model).toBe('');
    expect(except.temperature).toBe('');
    expect(except.steps).toBe('');
    expect(except.hidden).toBe(true);
  });

  it('maps a valid form to the wire input with trimmed values and numeric optionals', () => {
    const input = customAgentInputFromForm(
      validForm({
        name: '  reviewer2  ',
        description: '  Review it  ',
        model: '  claude-sonnet-4-5 ',
        toolsMode: 'allow',
        toolsText: ' read, glob  read, grep ',
        temperature: ' 0.7 ',
        steps: ' 9 ',
        prompt: '  Review carefully.  ',
        hidden: true,
        scope: 'global',
      }),
    );
    expect(input).toEqual({
      name: 'reviewer2',
      description: 'Review it',
      mode: 'primary',
      model: 'claude-sonnet-4-5',
      tools_mode: 'allow',
      tools: ['read', 'glob', 'grep'],
      permissions: [],
      temperature: 0.7,
      steps: 9,
      prompt: 'Review carefully.',
      hidden: true,
      scope: 'global',
    });
  });

  it('normalizes an empty tool list to Inherit and blank sampling fields to null', () => {
    const allowEmpty = customAgentInputFromForm(
      validForm({ toolsMode: 'allow', toolsText: '  ,  ', temperature: '', steps: '' }),
    );
    expect(allowEmpty.tools_mode).toBe('inherit');
    expect(allowEmpty.tools).toEqual([]);
    expect(allowEmpty.temperature).toBeNull();
    expect(allowEmpty.steps).toBeNull();
    expect(allowEmpty.model).toBeNull();
    const exceptEmpty = customAgentInputFromForm(validForm({ toolsMode: 'except', toolsText: '' }));
    expect(exceptEmpty.tools_mode).toBe('inherit');
    expect(exceptEmpty.tools).toEqual([]);
    const exceptNames = customAgentInputFromForm(
      validForm({ toolsMode: 'except', toolsText: 'write bash' }),
    );
    expect(exceptNames.tools_mode).toBe('except');
    expect(exceptNames.tools).toEqual(['write', 'bash']);
  });
});

describe('custom agent validation mirrors the Rust host (T82)', () => {
  it('accepts the documented name pattern and rejects invalid/reserved/Windows names', () => {
    expect(RESERVED_AGENT_NAMES).toEqual(['build', 'plan', 'explore', 'general']);
    for (const good of ['a', 'reviewer2', 'a-b_c', '0agent', 'a'.repeat(AGENT_NAME_MAX_CHARS)]) {
      expect(validateAgentName(good), good).toBeNull();
    }
    expect(agentNameFormatError('')).toBe('Enter an agent name.');
    expect(validateAgentName('   ')).toBe('Enter an agent name.');
    for (const bad of ['Upper', 'with space', '../escape', 'a/b', '-lead', '_lead']) {
      expect(validateAgentName(bad), bad).toContain('not a valid agent name');
    }
    expect(validateAgentName('a'.repeat(AGENT_NAME_MAX_CHARS + 1))).toContain('at most 32');
    expect(validateAgentName('con')).toContain('reserved filename on Windows');
    expect(validateAgentName('com1')).toContain('reserved filename on Windows');
    for (const reserved of ['build', 'plan', 'explore', 'general']) {
      expect(isReservedAgentName(reserved)).toBe(true);
      expect(validateAgentName(reserved)).toContain('built-in agent name');
    }
    // Format-only validation (Delete) accepts a pre-existing reserved-name file.
    expect(agentNameFormatError('plan')).toBeNull();
    expect(agentNameFormatError('build')).toBeNull();
    expect(agentNameFormatError('../plan')).not.toBeNull();
  });

  it('validates the description (required, ≤240 chars, one line)', () => {
    expect(validateAgentDescription('Reviews a change')).toBeNull();
    expect(validateAgentDescription('  ')).toContain('Enter a short description');
    expect(validateAgentDescription('d'.repeat(AGENT_DESCRIPTION_MAX_CHARS))).toBeNull();
    expect(validateAgentDescription('d'.repeat(AGENT_DESCRIPTION_MAX_CHARS + 1))).toContain('240');
    expect(validateAgentDescription('two\nlines')).toContain('single line');
    expect(validateAgentDescription('tab\there')).toContain('single line');
  });

  it('validates the prompt (required, 32 KiB bytes, control characters)', () => {
    expect(validateAgentPrompt('You are a reviewer.')).toBeNull();
    expect(validateAgentPrompt('  \n ')).toContain('Enter the system prompt');
    expect(validateAgentPrompt('bad\0prompt')).toContain('NUL');
    expect(validateAgentPrompt('bad\u0007prompt')).toContain('control characters');
    expect(validateAgentPrompt('line one\nline two\tindented\r\n')).toBeNull();
    expect(validateAgentPrompt('x'.repeat(AGENT_BODY_MAX_BYTES))).toBeNull();
    expect(validateAgentPrompt('x'.repeat(AGENT_BODY_MAX_BYTES + 1))).toContain('32 KiB');
    // Multi-byte prompts count UTF-8 bytes, not characters.
    expect(agentPromptByteLength('é')).toBe(2);
    expect(agentPromptByteLength('  é  ')).toBe(2);
    expect(validateAgentPrompt('é'.repeat(AGENT_BODY_MAX_BYTES / 2 + 1))).toContain('32 KiB');
  });

  it('counts Unicode characters and rejects C1 controls as the agent store does', () => {
    expect(validateAgentModel('🧭'.repeat(AGENT_MODEL_MAX_CHARS))).toBeNull();
    expect(validateAgentModel('🧭'.repeat(AGENT_MODEL_MAX_CHARS + 1))).toContain('128');
    expect(validateAgentModel('route/abc\u0080def')).toContain('control');
  });

  it('validates the optional model id', () => {
    expect(validateAgentModel('')).toBeNull();
    expect(validateAgentModel('  ')).toBeNull();
    expect(validateAgentModel('claude-sonnet-4-5')).toBeNull();
    expect(validateAgentModel('provider/model-1')).toBeNull();
    expect(validateAgentModel('m'.repeat(AGENT_MODEL_MAX_CHARS))).toBeNull();
    expect(validateAgentModel('m'.repeat(AGENT_MODEL_MAX_CHARS + 1))).toContain('128');
    expect(validateAgentModel('bad model')).toContain('spaces');
    expect(validateAgentModel('bad\nmodel')).toContain('spaces');
  });

  it('validates optional temperature (0–2) and steps (1–100)', () => {
    for (const good of ['', '  ', '0', '2', '0.3', '1.75', '.5', '2.0']) {
      expect(validateAgentTemperature(good), good).toBeNull();
    }
    for (const bad of ['-0.1', '2.01', '3', 'hot', '1e2', 'NaN', 'Infinity', '0.3.1']) {
      expect(validateAgentTemperature(bad), bad).toContain('between 0 and 2');
    }
    for (const good of ['', '  ', '1', '100', '9', '007']) {
      expect(validateAgentSteps(good), good).toBeNull();
    }
    for (const bad of ['0', '101', '-1', '1.5', 'ten', '1e2']) {
      expect(validateAgentSteps(bad), bad).toContain('between 1 and 100');
    }
  });

  it('parses tool lists by comma/space, dedupes, and validates names/counts', () => {
    expect(parseAgentToolList(' read, glob  grep ')).toEqual(['read', 'glob', 'grep']);
    expect(parseAgentToolList('read, read, read')).toEqual(['read']);
    expect(parseAgentToolList('')).toEqual([]);
    expect(validateCustomAgentForm(validForm({ toolsText: 'read, glob' })).tools).toBeUndefined();
    const bad = validateCustomAgentForm(validForm({ toolsText: 'read, bad$tool' }));
    expect(bad.tools).toContain('not a valid tool name');
    const badDot = validateCustomAgentForm(validForm({ toolsText: 'read, a/b' }));
    expect(badDot.tools).toContain('not a valid tool name');
    const tooMany = validateCustomAgentForm(
      validForm({ toolsText: Array.from({ length: 65 }, (_, index) => `tool${index}`).join(', ') }),
    );
    expect(tooMany.tools).toContain('at most 64');
    const allowEmpty = validateCustomAgentForm(validForm({ toolsMode: 'allow', toolsText: '' }));
    expect(allowEmpty.tools).toBeUndefined();
  });

  it('reports every invalid field and clears for a valid form', () => {
    const errors = validateCustomAgentForm(emptyCustomAgentForm());
    expect(customAgentFormHasErrors(errors)).toBe(true);
    expect(errors.name).toBe('Enter an agent name.');
    expect(errors.description).toContain('Enter a short description');
    expect(errors.prompt).toContain('Enter the system prompt');
    expect(errors.tools).toBeUndefined();
    expect(errors.model).toBeUndefined();
    expect(errors.temperature).toBeUndefined();
    expect(errors.steps).toBeUndefined();

    expect(validateCustomAgentForm(validForm())).toEqual({});
    expect(customAgentFormHasErrors(validateCustomAgentForm(validForm()))).toBe(false);
    // Editing validates everything except the locked name.
    const editing = validateCustomAgentForm(validForm({ name: 'plan' }), 'plan');
    expect(editing.name).toBeUndefined();
    expect(customAgentFormHasErrors(editing)).toBe(false);
    const editingBad = validateCustomAgentForm(validForm({ description: '' }), 'plan');
    expect(editingBad.description).toContain('Enter a short description');
  });
});

describe('custom agent list helpers (T82)', () => {
  it('labels modes/scopes, previews prompts and summarizes sampling', () => {
    expect(customAgentModeLabel('primary')).toBe('Primary');
    expect(customAgentModeLabel('subagent')).toBe('Subagent');
    expect(customAgentModeLabel('all')).toBe('All');
    expect(customAgentModeLabel('unknown')).toBe('All');
    expect(customAgentModeHelp('primary')).toContain('main chat agent');
    expect(customAgentModeHelp('subagent')).toContain('subagent tool');
    expect(customAgentModeHelp('all')).toContain('Both');
    expect(customAgentScopeLabel('project')).toBe('Project');
    expect(customAgentScopeLabel('global')).toBe('Global');
    expect(customAgentDescription({ description: '  ' })).toContain('No description yet');
    expect(customAgentDescription({ description: 'Reviews' })).toBe('Reviews');
    expect(customAgentPromptPreview('  line one\n\n line two   three ')).toBe('line one line two three');
    const long = customAgentPromptPreview('x'.repeat(200));
    expect(long.length).toBeLessThanOrEqual(140);
    expect(long.endsWith('…')).toBe(true);
    expect(customAgentSamplingSummary({ temperature: null, steps: null })).toBe('');
    expect(customAgentSamplingSummary({ temperature: 0.3, steps: 9 })).toBe(
      'temperature 0.3 · steps 9',
    );
    expect(customAgentSamplingSummary({ temperature: 0, steps: null })).toBe('temperature 0');
  });

  it('keeps alias, reserved and invalid rows non-editable; only canonical rows are deletable', () => {
    expect(customAgentEditable(ROW)).toBe(true);
    expect(customAgentEditable({ name: 'legacy', alias: true })).toBe(false);
    expect(customAgentEditable({ name: 'plan', alias: false })).toBe(false);
    expect(customAgentEditable({ name: 'BadName', alias: false })).toBe(false);
    expect(customAgentDeletable({ alias: false })).toBe(true);
    expect(customAgentDeletable({ alias: true })).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// T85 — per-agent permission map helpers (policy selects, pattern rows,
// bash alias, project narrowing, validation, list summary)
// ---------------------------------------------------------------------------

describe('custom agent permissions (T85)', () => {
  it('canonicalizes the bash alias to shell and splits parsed rules into policies + pattern rows', () => {
    expect(AGENT_PERMISSION_ACTIONS).toEqual([
      'read',
      'edit',
      'glob',
      'grep',
      'shell',
      'webfetch',
      'subagent',
      'mcp',
      'browser',
    ]);
    expect(canonicalAgentPermissionAction('bash')).toBe('shell');
    expect(canonicalAgentPermissionAction('  SHELL ')).toBe('shell');
    expect(canonicalAgentPermissionAction('edit')).toBe('edit');
    expect(canonicalAgentPermissionAction('todoread')).toBeNull();

    const parsed = agentPermissionsToForm([
      { action: 'shell', pattern: '*', effect: 'allow' },
      { action: 'shell', pattern: 'git *', effect: 'allow' },
      { action: 'webfetch', pattern: 'https://docs.rs/**', effect: 'deny' },
      { action: 'edit', pattern: '*', effect: 'ask' },
    ]);
    expect(parsed.policies.shell).toBe('allow');
    expect(parsed.policies.edit).toBe('ask');
    expect(parsed.policies.webfetch).toBe('inherit');
    expect(parsed.patterns).toEqual([
      { action: 'shell', pattern: 'git *', effect: 'allow' },
      { action: 'webfetch', pattern: 'https://docs.rs/**', effect: 'deny' },
    ]);
  });

  it('builds the payload from policy selects and pattern rows in canonical action order', () => {
    const form = validForm({
      scope: 'global',
      permissionPolicies: {
        ...emptyAgentPermissionPolicies(),
        read: 'allow',
        shell: 'ask',
      },
      permissionPatterns: [
        { action: 'read', pattern: '*.md', effect: 'deny' },
        { action: 'shell', pattern: 'git *', effect: 'allow' },
      ],
    });
    const rules = agentPermissionsFromForm(form);
    expect(rules).toEqual([
      { action: 'read', pattern: '*', effect: 'allow' },
      { action: 'read', pattern: '*.md', effect: 'deny' },
      { action: 'shell', pattern: '*', effect: 'ask' },
      { action: 'shell', pattern: 'git *', effect: 'allow' },
    ]);
    // The payload maps back to the same selects and pattern rows.
    const back = agentPermissionsToForm(rules);
    expect(back.policies.read).toBe('allow');
    expect(back.policies.shell).toBe('ask');
    expect(back.patterns).toEqual([
      { action: 'read', pattern: '*.md', effect: 'deny' },
      { action: 'shell', pattern: 'git *', effect: 'allow' },
    ]);

    // A scalar-only policy becomes one `*` rule; Inherit emits nothing.
    expect(
      agentPermissionsFromForm(
        validForm({
          scope: 'global',
          permissionPolicies: { ...emptyAgentPermissionPolicies(), edit: 'deny' },
        }),
      ),
    ).toEqual([{ action: 'edit', pattern: '*', effect: 'deny' }]);
    expect(
      agentPermissionsFromForm(
        validForm({ scope: 'project', permissionPolicies: emptyAgentPermissionPolicies() }),
      ),
    ).toEqual([]);
    const input = customAgentInputFromForm(validForm({ scope: 'global', permissionPatterns: [] }));
    expect(input.permissions).toEqual([]);
  });

  it('project scope is narrowing only: allow is dropped from payloads and reset when switching scope', () => {
    const form = validForm({
      scope: 'project',
      permissionPolicies: { ...emptyAgentPermissionPolicies(), read: 'deny', edit: 'allow' },
      permissionPatterns: [
        { action: 'shell', pattern: 'git *', effect: 'allow' },
        { action: 'shell', pattern: '*', effect: 'deny' },
        { action: 'read', pattern: '**/*.env', effect: 'ask' },
      ],
    });
    // Project allow entries (policy and pattern rows) are dropped; deny/ask stay.
    expect(agentPermissionsFromForm(form)).toEqual([
      { action: 'read', pattern: '*', effect: 'deny' },
      { action: 'read', pattern: '**/*.env', effect: 'ask' },
      { action: 'shell', pattern: '*', effect: 'deny' },
    ]);
    // Inline validation flags the Allow choices the host would have to drop.
    expect(validateAgentPermissions(form)).toBe(PROJECT_AGENT_PERMISSION_HINT);
    expect(
      validateAgentPermissions(
        validForm({
          scope: 'project',
          permissionPolicies: { ...emptyAgentPermissionPolicies(), read: 'deny', shell: 'ask' },
          permissionPatterns: [{ action: 'shell', pattern: 'rm *', effect: 'deny' }],
        }),
      ),
    ).toBeNull();

    // A project payload can never contain allow.
    const withPolicyAllow = validForm({
      scope: 'project',
      permissionPolicies: { ...emptyAgentPermissionPolicies(), edit: 'allow' },
      permissionPatterns: [{ action: 'shell', pattern: 'git *', effect: 'allow' }],
    });
    expect(agentPermissionsFromForm(withPolicyAllow)).toEqual([]);
    expect(validateAgentPermissions(withPolicyAllow)).toBe(PROJECT_AGENT_PERMISSION_HINT);

    // Switching a new agent to Project resets Allow selects to Inherit and
    // drops Allow pattern rows while keeping Ask/Deny choices.
    const narrowed = narrowPermissionsForProject(
      { ...emptyAgentPermissionPolicies(), edit: 'allow', read: 'deny', shell: 'ask' },
      [
        { action: 'shell', pattern: 'git *', effect: 'allow' },
        { action: 'shell', pattern: 'rm *', effect: 'deny' },
      ],
    );
    expect(narrowed.policies.edit).toBe('inherit');
    expect(narrowed.policies.read).toBe('deny');
    expect(narrowed.policies.shell).toBe('ask');
    expect(narrowed.patterns).toEqual([{ action: 'shell', pattern: 'rm *', effect: 'deny' }]);
  });

  it('validates permission patterns and rule caps inline', () => {
    expect(validateAgentPermissionPattern('git *')).toBeNull();
    expect(validateAgentPermissionPattern('*')).toBeNull();
    expect(validateAgentPermissionPattern('https://docs.rs/**')).toBeNull();
    expect(validateAgentPermissionPattern('**/*.env')).toBeNull();
    expect(validateAgentPermissionPattern('')).toContain('Enter a pattern');
    expect(validateAgentPermissionPattern('   ')).toContain('Enter a pattern');
    expect(validateAgentPermissionPattern('[unclosed')).toContain('not a valid permission pattern');
    expect(validateAgentPermissionPattern('{a,b')).toContain('not a valid permission pattern');
    expect(validateAgentPermissionPattern('x'.repeat(AGENT_PERMISSION_PATTERN_MAX_CHARS + 1))).toContain(
      'at most 256',
    );
    expect(validateAgentPermissionPattern('bad\u0007pattern')).toContain('control characters');
    expect(validateAgentPermissionPattern('x'.repeat(AGENT_PERMISSION_PATTERN_MAX_CHARS))).toBeNull();

    const blankRow = validForm({
      scope: 'project',
      permissionPatterns: [{ action: 'shell', pattern: '  ', effect: 'ask' }],
    });
    const errors = validateCustomAgentForm(blankRow);
    expect(errors.permissions).toContain('Rule 1');
    expect(errors.permissions).toContain('Enter a pattern');
    expect(customAgentFormHasErrors(errors)).toBe(true);
    expect(validateCustomAgentForm(validForm())).toEqual({});
    expect(
      validateCustomAgentForm(
        validForm({
          scope: 'global',
          permissionPatterns: [{ action: 'shell', pattern: 'git *', effect: 'allow' }],
        }),
      ),
    ).toEqual({});
    // The rule cap counts action policies + pattern rows (128 max).
    const tooMany = validForm({
      scope: 'global',
      permissionPolicies: { ...emptyAgentPermissionPolicies(), read: 'ask' },
      permissionPatterns: Array.from({ length: 128 }, (_, index) => ({
        action: 'shell' as const,
        pattern: `cmd-${index} *`,
        effect: 'ask' as const,
      })),
    });
    expect(validateAgentPermissions(tooMany)).toContain('at most 128');
  });

  it('summarizes permission maps for list rows and badge counts', () => {
    expect(customAgentPermissionSummary([])).toBe('');
    expect(customAgentPermissionSummary(undefined)).toBe('');
    expect(customAgentPermissionBadge([])).toBeNull();
    expect(customAgentPermissionBadge(undefined)).toBeNull();
    expect(customAgentPermissionSummary(ROW.permissions)).toBe(
      'Read 1 pattern · Edit deny · Shell * ask + 1 pattern',
    );
    expect(customAgentPermissionBadge(ROW.permissions)).toBe('Permissions: 4 rules');
    expect(
      customAgentPermissionSummary([
        { action: 'edit', pattern: '*', effect: 'deny' },
        { action: 'webfetch', pattern: 'https://*', effect: 'allow' },
        { action: 'webfetch', pattern: 'https://docs.rs/**', effect: 'allow' },
      ]),
    ).toBe('Edit deny · Web fetch 2 patterns');
    expect(customAgentPermissionBadge([{ action: 'edit', pattern: '*', effect: 'deny' }])).toBe(
      'Permissions: 1 rule',
    );
  });
});
