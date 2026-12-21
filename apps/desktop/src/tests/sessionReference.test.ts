import { describe, expect, it } from 'vitest';
import { filterPaletteSessions, paletteResults } from '../lib/palette';
import { matchSessionTitles, parseSessionReference, referenceMatch } from '../lib/sessionReference';
import { sessionMentionToken } from '../lib/sessionMentions';
import { NOW, session } from './fixtures';

const local = 'C:/demo';
const remote = 'D:/demo';
const id = 'abcd0001-1111-4111-8111-1234567890ab';
const mention = '@session:' + id;
const target = { ...session({ id, title: 'Original' }), workspace_path: remote };
const note = {
  ...session({ id: 'abcd0002-1111-4111-8111-1234567890ab', title: 'See ' + mention, updated_at: NOW + 1 }),
  workspace_path: local,
};
const projects = [local, remote].map((path) => ({ path, name: 'demo', updated_at: NOW, session_count: 1 }));
const board = { workspacePath: local, sessions: [note], activeSession: note };
const source = { workspace_path: local, projects, sessions: [target, note] };
const inventory = { board, source, error: false, loading: false, hidden: [], archived: [], pending: [] };

describe('exact copied session references', () => {
  it('recognizes only whole canonical IDs and emitted mention tokens', () => {
    expect(sessionMentionToken(id)).toBe(mention);
    expect(parseSessionReference(' ' + id.toUpperCase() + ' ')).toBe(id);
    expect(parseSessionReference('@session:' + id.toUpperCase())).toBe(id);
    for (const raw of ['', '00000000-0000-0000-0000-000000000000', id.slice(0, 8), id.slice(0, -1),
      id + 'a', 'x' + id, 'session:' + id, '@session: ' + id, '@Session:' + id, '/' + mention, mention + '/',
      mention + '?x', 'See ' + mention, mention + '.', '(' + mention + ')', id.replaceAll('-', '')]) {
      expect(parseSessionReference(raw), raw).toBeNull();
    }
  });

  it('ranks a reference before pinned literal title matches, still respecting limits, modes and fragments', () => {
    for (const query of [id, mention]) {
      expect(matchSessionTitles([note, target], query, [note.id])).toEqual([target, note]);
      expect(filterPaletteSessions([note, target], query, 1, [note.id])).toEqual([target]);
      expect(filterPaletteSessions([note, target], query, 0)).toEqual([]);
      for (const mode of ['quick', 'all'] as const) {
        const hits = paletteResults([], [note, target], query, [note.id], [{ path: id, name: id, dir: '' }], {
          inventory, mode, projects: [{ path: '/' + id, name: id, sessionCount: 1, isCurrent: false, updatedAt: NOW }],
        });
        expect(hits.entries[0]).toEqual({ kind: 'session', session: target, reference: true });
        expect(hits.sessions).toEqual([target, note]);
      }
      for (const mode of ['commands', 'projects', 'archived'] as const) {
        expect(paletteResults([], [target], query, [], [], { inventory, mode, archived: [target] }).sessions).toEqual([]);
      }
    }
    expect(filterPaletteSessions([note, target], 'abcd0001')).toEqual([note]);
    expect(filterPaletteSessions([{ ...target, title: mention }], mention)).toHaveLength(1);
  });

  it('requires one visible primary owner, with no access through the de-duplicated inventory', () => {
    expect(referenceMatch([target], mention, inventory)).toBe(target);
    expect(referenceMatch([target, target], mention)).toBeNull();
    const literal = { ...target, title: mention };
    expect(filterPaletteSessions([literal, literal, note], mention)).toEqual([note]);
    expect(referenceMatch([{ ...target, parent_id: note.id }], mention)).toBeNull();
    expect(referenceMatch([{ ...target, workspace_path: '..' }], mention)).toBeNull();
    for (const changes of [
      { loading: true }, { error: true }, { source: undefined }, { archived: [id] }, { hidden: [id] }, { pending: [id] },
      { board: { ...board, activeSession: target } }, { source: { ...source, workspace_path: remote } },
      { source: { ...source, projects: [projects[0]!] } }, { source: { ...source, projects: [...projects, projects[1]!] } },
      { source: { ...source, sessions: [target, target] } }, { source: { ...source, sessions: [note] } },
      { source: { ...source, sessions: [{ ...target, created_at: 1 }] } },
      { source: { ...source, sessions: [{ ...target, parent_id: note.id }] } },
    ]) expect(referenceMatch([target], mention, { ...inventory, ...changes })).toBeNull();
    const localOnly = { ...inventory, source: { ...source, sessions: [] } };
    expect(referenceMatch([note], note.id, localOnly)).toBe(note);
    expect(referenceMatch([note], note.id, { ...inventory, board: { ...board, sessions: [note, note] } })).toBeNull();
  });
});
