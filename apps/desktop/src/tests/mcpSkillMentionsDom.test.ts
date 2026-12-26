import { expect, it } from 'vitest';
import { filterSkills } from '../lib/composer';
import { reviewedChoiceIndex, type PopupItem } from '../lib/composerChoice';
import { verifiedMentions } from '../lib/mcpSkillMentions';
import { SESSION_ID, SESSION_ID_2 } from './fixtures';

const first = { id: 'team-1:ref.cli', server: 'team-1' };
const second = { id: 'many.tools:_~tools.index', server: 'many.tools' };
const listing = { workspace_path: '/work', revision: SESSION_ID, items: [first, second] };
const rows = verifiedMentions('/work', listing);

it('retains exact namespaced identifiers and only inert, local display metadata', () => {
  const extra = { ...first, path: '/secret', description: '<iframe>private</iframe>' };
  expect(verifiedMentions('/work', { ...listing, items: [extra] }))
    .toEqual([{ scope: 'mcp', revision: SESSION_ID, ...first }]);
  expect(filterSkills(rows, 'cli')).toEqual([rows[0]]);
  expect(filterSkills(rows, '~tools')).toEqual([rows[1]]);
  expect(filterSkills(rows, '', 1)).toEqual([rows[0]]);
});

it('rejects ambiguous, invalid, oversized, unowned and inactive responses', () => {
  for (const answer of [
    { ...listing, workspace_path: '/other' },
    { ...listing, revision: null }, { ...listing, revision: 'invalid' },
    { ...listing, items: [first, first] },
    { ...listing, items: Array.from({ length: 513 }, (_, index) => ({ ...first, id: 'team-1:' + index })) },
    { ...listing, items: [{ ...first, server: 'wrong' }] },
    ...['', 'team-1:', 'team-1:a b', 'team-1:a\u202E', 'team-1:abc\n', 'team-1:dir/file', 'team-1:skill://a',
      '@team-1:fake', 'team-1:%2F', 'team-1:' + 'a'.repeat(186)].map(id => ({
      ...listing, items: [second, { id, server: first.server }],
    })),
  ]) expect(verifiedMentions('/work', answer)).toEqual([]);
});

it('does not silently substitute a local skill or new connection with the same id', () => {
  const choice: PopupItem = { kind: 'skill', skill: rows[0] };
  expect(reviewedChoiceIndex([{ kind: 'skill', skill: { ...rows[0] } }], choice)).toBe(0);
  expect(reviewedChoiceIndex([{ kind: 'skill', skill: { ...rows[0], revision: SESSION_ID_2 } }], choice)).toBe(-1);
  expect(reviewedChoiceIndex([{ kind: 'skill', skill: {
    id: first.id, scope: 'global', name: 'local', description: null, path: 'SKILL.md',
  } }], choice)).toBe(-1);
});
