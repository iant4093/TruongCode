import { expect, it } from 'vitest';
import type { CompatibleSkillRow, CustomSkillRow } from '../contract';
import { compatibleSkillRows } from '../lib/skills';

const row = (id = 'Guide.v2'): CompatibleSkillRow => ({
  name: 'Documentação', id, path: '.agents/skills/' + id + '.md', autoinvoke: false,
});
const available = { compatible_skills: true, compatible_skills_blocked: false, custom_skill_rows: [] };
const read = (...rows: CompatibleSkillRow[]) => compatibleSkillRows({ ...available, compatible_skill_rows: rows });

it('keeps only inert metadata from each supported project skill layout', () => {
  const paths = [
    '.agents/skills/Guide.v2.md', '.agents/skills/Guide.v2/SKILL.md',
    '.claude/skills/Guide.v2.md', '.claude/skills/組/Guide.v2/SKILL.md',
    '.opencode/skills/Guide.v2.md', '.opencode/skills/a/b/c/d/e/Guide.v2/SKILL.md',
  ];
  for (const path of paths) {
    const source = { ...row(), path, body: 'discard', url: 'file:///private', description: 'discard' };
    expect(read(source)).toEqual([{ ...row(), path }]);
  }
  const entries = Array.from({ length: 64 }, (_, i) => row('id' + i));
  expect(read(...entries)).toEqual(entries);
  expect(read(...entries, row())).toBeNull();
  const limit = { ...row('Z'.repeat(64)), name: '🌌'.repeat(120) };
  expect(read(limit)).toEqual([limit]);
  expect(read({ ...limit, name: limit.name + 'x' })).toBeNull();
});

it('hides disabled, vetoed, partial, malformed or colliding compatibility lists', () => {
  const loaded = { ...available, compatible_skill_rows: [row()] };
  expect(compatibleSkillRows({ ...loaded, compatible_skills: false })).toEqual([]);
  expect(compatibleSkillRows({ ...loaded, compatible_skills_blocked: true })).toEqual([]);
  expect(compatibleSkillRows({ ...loaded, compatible_skills_blocked: undefined })).toEqual([]);
  expect(compatibleSkillRows({ ...loaded, custom_skill_rows: [{ id: 'guide.V2' } as CustomSkillRow] })).toBeNull();
  expect(compatibleSkillRows(available)).toBeNull();
  expect(read()).toEqual([]);
  expect(read(row(), row('GUIDE.V2'))).toBeNull();
  const malformed: unknown[] = [null, [], 1, 'invalid', { ...row(), autoinvoke: 1 }];
  for (const value of malformed) {
    expect(read(row('valid'), value as CompatibleSkillRow)).toBeNull();
  }
  for (const id of ['.dot', '-bad', 'foo.', 'skill', 'Skills', 'aux', 'CoM9.a', 'LPT1', 'a'.repeat(65), 'a/b', 'x y']) {
    expect(read(row(id))).toBeNull();
  }
  for (const name of ['', '  ', '\r', 'a\u200bb', 'a\u2067', 'x\ud800']) {
    expect(read({ ...row(), name })).toBeNull();
  }
});

it('rejects absolute, mismatched, hidden, excessive and editor-owned path labels', () => {
  const id = row().id;
  for (const path of [
    '/home/.agents/skills/Guide.v2.md', '.claude/skills/other.md', '.agents/skills/guide.v2.md',
    '.agents/skills/folder/Guide.v2.md', '.agents/skills/Guide.v2/SKILL.MD',
    '.opencode/skills/Guide.v2/SKILL.md', '.github/skills/Guide.v2.md', '.agents/skills/Guide.v2.md#7',
    ...['', '..', '.', '.env', 'node_modules', 'target', 'dist', 'a/b/c/d/e/f', 'C:', 'x\\y',
      'é'.repeat(502), 'b\u202e', 'a\u0000', 'a.', 'b '].map((part) => '.agents/skills/' + part + '/' + id + '/SKILL.md'),
  ]) {
    expect(read(row('valid'), { ...row(), path }), path).toBeNull();
  }
});
