import { describe, expect, it } from 'vitest';
import { filterPaletteSessions, paletteResults } from '../lib/palette';
import { matchSessionTitles, parseSessionReference, referenceMatch, unresolvedReference } from '../lib/sessionReference';
import { filterMentionSessions, sessionMentionToken } from '../lib/sessionMentions';
import { buildMentionItems } from '../lib/composer';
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
  it('restricts explicit lookup to unambiguous owners outside the recent list', () => {
    const older = { ...source, sessions: [note] };
    const localBoard = { ...board, sessions: [target, note] };
    expect(unresolvedReference(id, '', board, older)).toBe(true);
    expect(unresolvedReference(id, remote, board, older)).toBe(true);
    expect(unresolvedReference(id, local, localBoard, older)).toBe(true);
    expect(unresolvedReference(id, remote, localBoard, older)).toBe(false);
    expect(unresolvedReference(id, '', board, source)).toBe(false);
    expect(unresolvedReference(id, '', board, { ...older, workspace_path: remote })).toBe(false);
    expect(unresolvedReference(id, '', board, { ...older, projects: [] })).toBe(false);
    expect(unresolvedReference(id, '', board, { ...older, sessions: [{ ...target, id: id.toUpperCase() }] })).toBe(false);
    expect(unresolvedReference(id, remote, board, { ...older, projects: [...projects, projects[1]!] })).toBe(false);
    for (const sessions of [[target, target], [{ ...target, id: id.toUpperCase() }],
      [{ ...target, parent_id: note.id }], [{ ...target, created_at: 0 }]]) {
      expect(unresolvedReference(id, '', { ...board, sessions }, older)).toBe(false);
    }
  });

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

describe('full session tokens only identify their visible owner', () => {
  const spoof = { ...note, title: mention };
  const command = { id: 'open-folder' as const, label: mention, description: mention, keywords: [mention] };
  const file = { path: mention, name: mention, dir: '' };
  const project = { path: '/' + mention, name: mention, sessionCount: 1, isCurrent: false, updatedAt: NOW };
  it('excludes same-title tricks, including punctuation and formatting, without losing ordinary searches', () => {
    for (const title of [mention, '  ' + mention.toUpperCase() + ' ', '\u200b(' + mention + ')\u200e', mention + mention]) {
      const falseHit = { ...spoof, title };
      expect(matchSessionTitles([falseHit], mention, [])).toEqual([]);
      expect(filterPaletteSessions([falseHit, target], mention, 10, [spoof.id])).toEqual([target]);
      expect(filterPaletteSessions([falseHit], mention.slice(0, -1))).toEqual([falseHit]);
      expect(filterPaletteSessions([falseHit], id)).toEqual([falseHit]);
    }
    expect(matchSessionTitles([note, target], mention, [])).toEqual([target, note]);
    expect(matchSessionTitles([note], 'See ' + mention, [])).toEqual([note]);
    expect(matchSessionTitles([{ ...target, title: mention }], mention, [])).toHaveLength(1);
  });

  it('prevents fallback across every switcher and command scope, including an untrusted stale inventory', () => {
    for (const mode of ['quick', 'sessions', 'all', 'archived', 'projects', 'commands', 'workers', 'closed'] as const) {
      for (const changes of [
        { loading: true }, { error: true }, { source: undefined }, { archived: [id] }, { pending: [id] },
        { hidden: [id] }, { source: { ...source, sessions: [target, target] } },
        { source: { ...source, sessions: [target, { ...target, id: id.toUpperCase() }] } },
        { source: { ...source, sessions: [{ ...target, created_at: NOW + 1 }] } },
        { source: { ...source, sessions: [{ ...target, parent_id: note.id }] } },
      ]) {
        expect(paletteResults([command], [spoof, target], mention, [spoof.id], [file], {
          mode, inventory: { ...inventory, ...changes }, projects: [project], archived: [spoof],
          recentFiles: [file], showQuickActions: true, includeSettings: true,
        }).entries).toEqual([]);
      }
    }
    for (const changes of [{ hidden: [note.id] }, { pending: [note.id] }, { archived: [note.id] }]) {
      expect(filterPaletteSessions([note], mention, 10, [], { ...inventory, ...changes })).toEqual([]);
    }
  });

  it('requires one exact eligible session, ignoring ambiguous roots, files, skills and agents', () => {
    const body = 'session:' + id.toUpperCase();
    const agent = { name: body, mode: 'primary', scope: 'project', description: '', model: null, tools: 'inherit' };
    const skill = { id: body, name: body, description: null, path: body, scope: 'project' as const };
    for (const rows of [
      [note], [spoof], [target, target], [target, { ...target, created_at: NOW + 1 }],
      [{ ...target, parent_id: note.id }], [{ ...target, workspace_path: '../elsewhere' }],
      [{ ...target, created_at: 0 }], [target, { ...target, parent_id: note.id }],
    ]) {
      expect(filterMentionSessions(rows, body)).toEqual([]);
      expect(buildMentionItems([body], [skill], rows, body, {}, [agent])).toEqual([]);
    }
    expect(filterMentionSessions([target, spoof], mention, 0)).toEqual([]);
    expect(buildMentionItems([body], [skill], [spoof, target], body, {}, [agent]))
      .toEqual([{ kind: 'session', session: target }]);
    expect(filterMentionSessions([spoof], 'session:abcd')).toEqual([spoof]);
    expect(filterMentionSessions([spoof], id)).toEqual([spoof]);
  });
});
