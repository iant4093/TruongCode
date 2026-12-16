// T107 pure helpers: env-secret name/value validation mirrors the Rust host,
// reserved names, rotate/override/cap hints, masked display, updated labels
// and the write-only helper text. No DOM or Tauri required.
import { describe, expect, it } from 'vitest';
import type { EnvSecretDto, EnvSecretsOverview } from '../contract';
import {
  MASKED_SECRET_VALUE,
  RESERVED_SECRET_NAMES,
  RESERVED_SECRET_PREFIXES,
  SECRETS_PER_SCOPE_MAX,
  SECRET_NAME_MAX_CHARS,
  SECRET_NAME_PATTERN,
  SECRET_SCOPE_META,
  SECRET_VALUE_MAX_BYTES,
  isReservedSecretName,
  reservedSecretSuggestion,
  secretCounts,
  secretFormHasErrors,
  secretInjectionHint,
  secretOverridesGlobal,
  secretRowKey,
  secretScopeAtCapacity,
  secretScopeLabel,
  secretUpdatedLabel,
  secretValueByteLength,
  secretWillRotate,
  sortedSecretRows,
  validateSecretForm,
  validateSecretName,
  validateSecretValue,
} from '../lib/secrets';

const WORKSPACE = '/work/TruongCode';

function row(overrides: Partial<EnvSecretDto> & Pick<EnvSecretDto, 'name' | 'scope'>): EnvSecretDto {
  return { updated_at: 1_797_000_000_000, ...overrides };
}

function overview(
  overrides: Partial<EnvSecretsOverview> = {},
): EnvSecretsOverview {
  return {
    workspace_path: WORKSPACE,
    workspace_name: 'TruongCode',
    global: [],
    project: [],
    max_per_scope: SECRETS_PER_SCOPE_MAX,
    ...overrides,
  };
}

describe('secret name validation (T107)', () => {
  it('accepts uppercase POSIX identifiers up to 64 characters', () => {
    expect(SECRET_NAME_PATTERN.test('A')).toBe(true);
    expect(validateSecretName('A')).toBeNull();
    expect(validateSecretName('DEPLOY_TOKEN')).toBeNull();
    expect(validateSecretName('ELEVENLABS_API_KEY')).toBeNull();
    expect(validateSecretName('OPENAI_API_KEY')).toBeNull();
    expect(validateSecretName('DB_PASSWORD_2')).toBeNull();
    expect(validateSecretName('A1_B2_C3')).toBeNull();
    const longest = `A${'B'.repeat(SECRET_NAME_MAX_CHARS - 1)}`;
    expect(longest).toHaveLength(64);
    expect(validateSecretName(longest)).toBeNull();
  });

  it('rejects empty, lowercase, leading digits, punctuation, spaces and over-long names', () => {
    for (const name of [
      '',
      'lowercase',
      'mixedCase',
      '1LEADING',
      '_LEADING',
      'HAS-DASH',
      'HAS SPACE',
      'HAS.DOT',
      'HAS/SLASH',
      'HAS$DOLLAR',
      'ÁCCENT',
      'A'.repeat(SECRET_NAME_MAX_CHARS + 1),
    ]) {
      const error = validateSecretName(name);
      expect(error, `name ${JSON.stringify(name)}`).not.toBeNull();
      if (name === '') {
        expect(error).toContain('Enter a name');
      } else {
        expect(error).toContain('Use uppercase letters, digits and underscores');
      }
    }
  });

  it('blocks reserved and dangerous names with a dedicated-name suggestion', () => {
    for (const name of [
      'PATH',
      'HOME',
      'SHELL',
      'USER',
      'LOGNAME',
      'PWD',
      'OLDPWD',
      'IFS',
      'ENV',
      'BASH_ENV',
      'PROMPT_COMMAND',
      'TMPDIR',
      'NODE_OPTIONS',
      'PYTHONSTARTUP',
      'LD_PRELOAD',
      'LD_LIBRARY_PATH',
      'DYLD_INSERT_LIBRARIES',
      'DYLD_LIBRARY_PATH',
      'XDG_CONFIG_HOME',
      'OPENCODE_SESSION_ID',
      'OPENCODE_PASSWORD',
      'TRUONGCODE_ANYTHING',
      'BASH_FUNC_ECHO',
    ]) {
      expect(isReservedSecretName(name), name).toBe(true);
      const error = validateSecretName(name);
      expect(error, name).not.toBeNull();
      expect(error).toContain('reserved');
      expect(error).toContain(reservedSecretSuggestion(name));
    }
    expect(reservedSecretSuggestion('LD_PRELOAD')).toBe('APP_LD_PRELOAD');
    expect(reservedSecretSuggestion('OPENCODE_FLAGS')).toBe('OPENCODE_APP_TOKEN');
    expect(reservedSecretSuggestion('TRUONGCODE_X')).toBe('TRUONGCODE_APP_TOKEN');
    expect(reservedSecretSuggestion('XDG_DATA_HOME')).toBe('XDG_APP_SETTING');
    expect(reservedSecretSuggestion('PATH')).toBe('APP_API_KEY');
  });

  it('never blocks ordinary API keys, tokens, secrets or passwords', () => {
    for (const name of [
      'ELEVENLABS_API_KEY',
      'DEPLOY_TOKEN',
      'NPM_TOKEN',
      'MY_SECRET',
      'DB_PASSWORD',
      'GITHUB_TOKEN',
      'CUSTOM_API_KEY',
      'STRIPE_SECRET_KEY',
    ]) {
      expect(isReservedSecretName(name), name).toBe(false);
      expect(validateSecretName(name), name).toBeNull();
    }
  });

  it('keeps the reserved lists non-empty and prefix-based for loader/app namespaces', () => {
    expect(RESERVED_SECRET_NAMES).toContain('PATH');
    expect(RESERVED_SECRET_NAMES).not.toContain('ELEVENLABS_API_KEY');
    for (const prefix of ['LD_', 'DYLD_', 'XDG_', 'OPENCODE_', 'TRUONGCODE_', 'BASH_FUNC_']) {
      expect(RESERVED_SECRET_PREFIXES).toContain(prefix);
    }
  });
});

describe('secret value validation (T107)', () => {
  it('rejects empty, all-whitespace and NUL values', () => {
    expect(validateSecretValue('')).toContain('Enter a secret value');
    for (const value of [' ', '   ', '\t', '\n', ' \t\n ']) {
      expect(validateSecretValue(value), JSON.stringify(value)).toContain('only whitespace');
    }
    expect(validateSecretValue('has\0nul')).toContain('NUL');
  });

  it('allows exactly 16 KiB and rejects one byte more (byte length, not chars)', () => {
    expect(SECRET_VALUE_MAX_BYTES).toBe(16 * 1024);
    const exact = 'x'.repeat(SECRET_VALUE_MAX_BYTES);
    expect(validateSecretValue(exact)).toBeNull();
    expect(validateSecretValue('x'.repeat(SECRET_VALUE_MAX_BYTES + 1))).toContain('too large');
    // Multibyte UTF-8: 8192 two-byte characters = 16384 bytes, 8193 = 16386.
    const twoByteExact = 'é'.repeat(8192);
    expect(secretValueByteLength(twoByteExact)).toBe(16384);
    expect(validateSecretValue(twoByteExact)).toBeNull();
    expect(validateSecretValue('é'.repeat(8193))).toContain('too large');
    // Emoji is 4 bytes.
    expect(secretValueByteLength('🔑')).toBe(4);
  });

  it('never trims and allows surrounding whitespace when not all-whitespace', () => {
    expect(validateSecretValue('  padded value  ')).toBeNull();
    expect(validateSecretValue('  padded value  \n')).toBeNull();
    expect(validateSecretValue('a b')).toBeNull();
  });
});

describe('secret form validation (T107)', () => {
  it('add: reports name and value errors independently', () => {
    expect(
      validateSecretForm({ name: 'GOOD_NAME', value: 'secret-123', scope: 'project' }, { editing: false }),
    ).toEqual({});
    expect(
      validateSecretForm({ name: '', value: '', scope: 'project' }, { editing: false }).name ?? '',
    ).toContain('Enter a name');
    const errors = validateSecretForm({ name: 'bad-name', value: '   ', scope: 'project' }, { editing: false });
    expect(errors.name).toContain('uppercase letters, digits and underscores');
    expect(errors.value).toContain('only whitespace');
    expect(secretFormHasErrors(errors)).toBe(true);
    expect(
      secretFormHasErrors(validateSecretForm({ name: 'GOOD', value: 'ok-value', scope: 'global' }, { editing: false })),
    ).toBe(false);
  });

  it('rotate: name is locked (not validated) but a new value is required', () => {
    const empty = validateSecretForm({ name: 'BAD-NAME', value: '', scope: 'project' }, { editing: true });
    expect(empty.name).toBeUndefined();
    expect(empty.value).toContain('Enter a new value');
    expect(
      validateSecretForm({ name: 'ANY', value: 'new-secret-value', scope: 'project' }, { editing: true }),
    ).toEqual({});
    // A rotate value still obeys the normal value rules.
    expect(
      validateSecretForm({ name: 'ANY', value: '  ', scope: 'project' }, { editing: true }).value,
    ).toContain('only whitespace');
  });
});

describe('secret list helpers (T107)', () => {
  it('computes rotate/override/capacity hints', () => {
    const state = overview({
      global: [row({ name: 'SHARED_KEY', scope: 'global' })],
      project: [row({ name: 'SHARED_KEY', scope: 'project' }), row({ name: 'ONLY_PROJECT', scope: 'project' })],
    });
    expect(secretWillRotate(state, 'SHARED_KEY', 'project')).toBe(true);
    expect(secretWillRotate(state, 'SHARED_KEY', 'global')).toBe(true);
    expect(secretWillRotate(state, 'NEW_KEY', 'project')).toBe(false);
    expect(secretWillRotate(null, 'SHARED_KEY', 'project')).toBe(false);
    expect(secretWillRotate(state, '', 'project')).toBe(false);
    expect(secretOverridesGlobal(state, 'SHARED_KEY')).toBe(true);
    expect(secretOverridesGlobal(state, 'ONLY_PROJECT')).toBe(false);
    expect(secretOverridesGlobal(state, 'SHARED_KEY'.toLowerCase())).toBe(false);
    expect(secretOverridesGlobal(null, 'SHARED_KEY')).toBe(false);

    const full = overview({
      global: Array.from({ length: SECRETS_PER_SCOPE_MAX }, (_, index) =>
        row({ name: `GLOBAL_${index}`, scope: 'global' }),
      ),
      project: [row({ name: 'P1', scope: 'project' })],
    });
    expect(secretScopeAtCapacity(full, 'NEW_NAME', 'global')).toBe(true);
    expect(secretScopeAtCapacity(full, 'GLOBAL_0', 'global')).toBe(false);
    expect(secretScopeAtCapacity(full, 'NEW_NAME', 'project')).toBe(false);
    expect(secretScopeAtCapacity(null, 'NEW_NAME', 'global')).toBe(false);
  });

  it('counts and sorts rows without mutating the input', () => {
    const state = overview({
      global: [row({ name: 'Z_KEY', scope: 'global' }), row({ name: 'A_KEY', scope: 'global' })],
      project: [row({ name: 'M_KEY', scope: 'project' })],
    });
    expect(secretCounts(state)).toEqual({ total: 3, global: 2, project: 1 });
    const globalRows = state.global;
    const sorted = sortedSecretRows(globalRows);
    expect(sorted.map((entry) => entry.name)).toEqual(['A_KEY', 'Z_KEY']);
    expect(globalRows.map((entry) => entry.name)).toEqual(['Z_KEY', 'A_KEY']);
    expect(secretRowKey(row({ name: 'A_KEY', scope: 'global' }))).toBe('global:A_KEY');
  });

  it('labels scopes and builds the write-only injection helper', () => {
    expect(secretScopeLabel('project')).toBe('Project');
    expect(secretScopeLabel('global')).toBe('Global');
    expect(SECRET_SCOPE_META.project.id).toBe('project');
    expect(SECRET_SCOPE_META.global.id).toBe('global');
    expect(secretInjectionHint('DEPLOY_TOKEN')).toBe(
      'Injected into shell commands as $DEPLOY_TOKEN. Values are write-only and never shown again.',
    );
    expect(secretInjectionHint('')).toBe(
      'Injected into shell commands as $NAME. Values are write-only and never shown again.',
    );
    expect(MASKED_SECRET_VALUE).toBe('••••••••');
  });

  it('formats Updated labels relative to now, then as an absolute date', () => {
    const now = 1_797_000_000_000;
    expect(secretUpdatedLabel(now - 500, now)).toBe('Updated just now');
    expect(secretUpdatedLabel(now, now)).toBe('Updated just now');
    expect(secretUpdatedLabel(now - 59_999, now)).toBe('Updated just now');
    expect(secretUpdatedLabel(now - 60_000, now)).toBe('Updated 1m ago');
    expect(secretUpdatedLabel(now - 5 * 60_000, now)).toBe('Updated 5m ago');
    expect(secretUpdatedLabel(now - 2 * 3_600_000, now)).toBe('Updated 2h ago');
    expect(secretUpdatedLabel(now - 3 * 86_400_000, now)).toBe('Updated 3d ago');
    expect(secretUpdatedLabel(now - 7 * 86_400_000, now)).toMatch(/^Updated \d{4}-\d{2}-\d{2}$/);
    expect(secretUpdatedLabel(0, now)).toBe('Updated —');
    expect(secretUpdatedLabel(Number.NaN, now)).toBe('Updated —');
    // A future timestamp never renders a negative age.
    expect(secretUpdatedLabel(now + 60_000, now)).toBe('Updated just now');
  });
});
