// T86 pure helper tests: Settings → Skills validation (mirrors the Rust host),
// form ↔ wire conversion, list helpers and editability.
import { describe, expect, it } from 'vitest';
import type { CustomSkillRow } from '../contract';
import {
  RESERVED_SKILL_IDS,
  SKILL_BODY_MAX_BYTES,
  SKILL_DESCRIPTION_MAX_CHARS,
  SKILL_DISPLAY_NAME_MAX_CHARS,
  SKILL_ID_MAX_CHARS,
  customSkillBodyPreview,
  customSkillDescription,
  customSkillDisplayName,
  customSkillEditable,
  customSkillFormFromRow,
  customSkillFormHasErrors,
  customSkillInputFromForm,
  customSkillScopeLabel,
  customSkillTargetPath,
  emptyCustomSkillForm,
  isReservedSkillId,
  skillBodyByteLength,
  skillIdFormatError,
  validateCustomSkillForm,
  validateSkillBody,
  validateSkillDescription,
  validateSkillDisplayName,
  validateSkillId,
} from '../lib/skills';

function row(overrides: Partial<CustomSkillRow> = {}): CustomSkillRow {
  return {
    id: 'release-notes',
    name: 'Release Notes',
    description: 'Write user-facing release notes.',
    body: '# Release notes workflow\n\n1. Group changes.\n2. Keep it short.',
    scope: 'project',
    path: '/work/.opencode/skills/release-notes/SKILL.md',
    overrides_global: false,
    shadowed: false,
    extra_fields: [],
    ...overrides,
  };
}

describe('skills helpers — constants and identifiers (T86)', () => {
  it('mirrors the host caps and reserved ids', () => {
    expect(SKILL_ID_MAX_CHARS).toBe(32);
    expect(SKILL_DESCRIPTION_MAX_CHARS).toBe(240);
    expect(SKILL_DISPLAY_NAME_MAX_CHARS).toBe(120);
    expect(SKILL_BODY_MAX_BYTES).toBe(32 * 1024);
    expect(RESERVED_SKILL_IDS).toEqual(['skill', 'skills']);
    expect(isReservedSkillId('skill')).toBe(true);
    expect(isReservedSkillId('skills')).toBe(true);
    expect(isReservedSkillId('release-notes')).toBe(false);
  });

  it('validates slug ids: lowercase/digits/-/_ starting alphanumeric, max 32, no traversal', () => {
    expect(validateSkillId('release-notes')).toBeNull();
    expect(validateSkillId('a')).toBeNull();
    expect(validateSkillId('a'.repeat(32))).toBeNull();
    expect(validateSkillId('skill')).toContain('reserved skill id');
    expect(validateSkillId('skills')).toContain('reserved skill id');
    expect(validateSkillId('')).toContain('Enter a skill id');
    expect(validateSkillId('Release')).toContain('not a valid skill id');
    expect(validateSkillId('-lead')).toContain('not a valid skill id');
    expect(validateSkillId('has space')).toContain('not a valid skill id');
    expect(validateSkillId('dot.name')).toContain('not a valid skill id');
    expect(validateSkillId('../escape')).toContain('not a valid skill id');
    expect(validateSkillId('a/b')).toContain('not a valid skill id');
    expect(validateSkillId('a\\b')).toContain('not a valid skill id');
    expect(validateSkillId('a'.repeat(33))).toContain('at most 32 characters');
    expect(validateSkillId('con')).toContain('reserved filename on Windows');
    expect(validateSkillId('com1')).toContain('reserved filename on Windows');
    // The UI trims before sending; format-only check is what gates delete/edit.
    expect(skillIdFormatError('Legacy Skill')).toContain('not a valid skill id');
    expect(skillIdFormatError('skill')).toBeNull();
  });

  it('validates description, display name and body with exact caps and UTF-8 bytes', () => {
    expect(validateSkillDescription('')).toContain('Enter a short description');
    expect(validateSkillDescription('two\nlines')).toContain('single line');
    expect(validateSkillDescription('x'.repeat(240))).toBeNull();
    expect(validateSkillDescription('x'.repeat(241))).toContain('240 characters or fewer');

    expect(validateSkillDisplayName('')).toBeNull();
    expect(validateSkillDisplayName('  ')).toBeNull();
    expect(validateSkillDisplayName('n'.repeat(120))).toBeNull();
    expect(validateSkillDisplayName('n'.repeat(121))).toContain('120 characters or fewer');
    expect(validateSkillDisplayName('two\nlines')).toContain('single line');

    expect(validateSkillBody('   ')).toContain('Enter the instructions');
    expect(validateSkillBody('ok\u0000bad')).toContain('NUL bytes');
    expect(validateSkillBody('x'.repeat(SKILL_BODY_MAX_BYTES))).toBeNull();
    expect(validateSkillBody('x'.repeat(SKILL_BODY_MAX_BYTES + 1))).toContain('32 KiB');
    // UTF-8 bytes, not characters: 16,384 × 'é' = 32 KiB exact; one more fails.
    const utf8 = 'é'.repeat(SKILL_BODY_MAX_BYTES / 2);
    expect(skillBodyByteLength(utf8)).toBe(SKILL_BODY_MAX_BYTES);
    expect(validateSkillBody(utf8)).toBeNull();
    expect(validateSkillBody(`${utf8}é`)).toContain('32 KiB');
    // Surrounding whitespace does not count toward the byte cap.
    expect(validateSkillBody(`  ${'x'.repeat(SKILL_BODY_MAX_BYTES)}  `)).toBeNull();
  });
});

describe('skills helpers — form and wire conversion', () => {
  it('starts a new skill as Project with empty fields', () => {
    expect(emptyCustomSkillForm()).toEqual({
      id: '',
      name: '',
      description: '',
      body: '',
      scope: 'project',
    });
  });

  it('prefills an edit row and hides a default display name equal to the id', () => {
    expect(customSkillFormFromRow(row())).toEqual({
      id: 'release-notes',
      name: 'Release Notes',
      description: 'Write user-facing release notes.',
      body: '# Release notes workflow\n\n1. Group changes.\n2. Keep it short.',
      scope: 'project',
    });
    const defaultName = customSkillFormFromRow(
      row({ name: 'release-notes', description: null, body: 'Body' }),
    );
    expect(defaultName.name).toBe('');
    expect(defaultName.description).toBe('');
    const global = customSkillFormFromRow(row({ scope: 'global', name: 'Global Notes' }));
    expect(global.scope).toBe('global');
    expect(global.name).toBe('Global Notes');
  });

  it('builds trimmed wire input with null for a blank display name', () => {
    expect(
      customSkillInputFromForm({
        id: '  standup  ',
        name: '  Daily standup  ',
        description: '  Summarize  ',
        body: '  Body\n',
        scope: 'global',
      }),
    ).toEqual({
      id: 'standup',
      name: 'Daily standup',
      description: 'Summarize',
      body: 'Body',
      scope: 'global',
    });
    expect(
      customSkillInputFromForm({
        id: 'standup',
        name: '   ',
        description: 'Summarize',
        body: 'Body',
        scope: 'project',
      }).name,
    ).toBeNull();
  });

  it('validates the whole form and reports whether any field has an error', () => {
    expect(validateCustomSkillForm(emptyCustomSkillForm())).toEqual({
      id: 'Enter a skill id.',
      description: 'Enter a short description for the skill.',
      body: 'Enter the instructions for the skill.',
    });
    expect(customSkillFormHasErrors({})).toBe(false);
    expect(customSkillFormHasErrors({ id: 'Nope' })).toBe(true);
    const valid = validateCustomSkillForm({
      id: 'release-notes',
      name: 'Release Notes',
      description: 'Write notes.',
      body: 'Do the thing.',
      scope: 'project',
    });
    expect(valid).toEqual({});
    expect(customSkillFormHasErrors(valid)).toBe(false);
  });
});

describe('skills helpers — list and editability', () => {
  it('renders descriptions, previews and display names for the list', () => {
    expect(customSkillDescription(row())).toBe('Write user-facing release notes.');
    expect(customSkillDescription(row({ description: null }))).toBe(
      'No description yet — edit to add one.',
    );
    expect(customSkillDescription(row({ description: '   ' }))).toBe(
      'No description yet — edit to add one.',
    );
    expect(
      customSkillBodyPreview('# Title\n\n  A   body\twith whitespace  \n', 140),
    ).toBe('# Title A body with whitespace');
    const long = 'a'.repeat(160);
    const preview = customSkillBodyPreview(long, 140);
    expect(preview.length).toBeLessThanOrEqual(140);
    expect(preview.endsWith('…')).toBe(true);
    expect(customSkillDisplayName(row())).toBe('Release Notes');
    expect(customSkillDisplayName(row({ name: 'release-notes' }))).toBeNull();
    expect(customSkillDisplayName(row({ name: '' }))).toBeNull();
  });

  it('allows editing only valid non-reserved ids (reserved/invalid rows stay deletable)', () => {
    expect(customSkillEditable(row())).toBe(true);
    expect(customSkillEditable(row({ id: 'skill' }))).toBe(false);
    expect(customSkillEditable(row({ id: 'skills' }))).toBe(false);
    expect(customSkillEditable(row({ id: 'Legacy Skill' }))).toBe(false);
    expect(customSkillEditable(row({ id: 'Bad/Id' }))).toBe(false);
  });

  it('labels scopes and previews the target path for new skills', () => {
    expect(customSkillScopeLabel('project')).toBe('Project');
    expect(customSkillScopeLabel('global')).toBe('Global');
    expect(customSkillTargetPath('project', 'release-notes')).toBe(
      '.opencode/skills/release-notes/SKILL.md',
    );
    expect(customSkillTargetPath('global', 'release-notes')).toBe(
      'skills/release-notes/SKILL.md',
    );
    expect(customSkillTargetPath('project', '')).toBe(
      '.opencode/skills/<id>/SKILL.md',
    );
    expect(customSkillTargetPath('global', '')).toBe('skills/<id>/SKILL.md');
  });
});
