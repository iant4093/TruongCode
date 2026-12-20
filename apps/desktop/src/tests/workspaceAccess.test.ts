import { describe, expect, it } from 'vitest';
import { validAccessWorkspace, workspaceFallback, workspaceRequestFallback } from '../lib/workspaceAccess';

describe('open workspace permission default', () => {
  const choice = { workspace: '/work/alpha', enabled: true };
  const root = { id: 'root', parent_id: null };
  const child = { id: 'child', parent_id: root.id };
  const request = { id: 'approval', session_id: child.id, target: 'example' };
  const source = (workspacePath = choice.workspace) => ({
    workspacePath, sessions: [root, child], activeSession: root,
  });
  const empty = { workspacePath: choice.workspace, sessions: [], activeSession: null };
  const cache = (workspacePath = choice.workspace) =>
    ({ sessionId: root.id, workspacePath, board: source(workspacePath) });

  it('accepts canonical local paths and refuses ambiguous display text or path traversal', () => {
    for (const path of ['/work/alpha', '/work/日本語', 'C:/My Projects/demo', '//server/share/work', '/']) {
      expect(validAccessWorkspace(path), path).toBe(true);
    }
    for (const path of ['', ' ', './demo', '../demo', 'demo', 'C:demo', 'C:\\test', '/work/../demo',
      '/work/\n/new', '/work/\0path', '/work/\u202epath', '/demo ', '/work//demo', '//server']) {
      expect(validAccessWorkspace(path), path).toBe(false);
    }
  });

  it('resolves a transient override only for an exact workspace and restores either global setting', () => {
    expect(workspaceFallback(choice, choice.workspace, false)).toBe(true);
    expect(workspaceFallback({ ...choice, enabled: false }, choice.workspace, true)).toBe(false);
    for (const path of ['/another/alpha', '/work/Alpha', '/work/alpha/sub', '']) {
      expect(workspaceFallback(choice, path, true)).toBe(false);
    }
    expect(workspaceFallback(null, choice.workspace, true)).toBe(true);
    expect(workspaceFallback(null, choice.workspace, false)).toBe(false);
  });

  it('resolves only live chats or children with one verified workspace across the visible and hidden boards', () => {
    const test = (active: Parameters<typeof workspaceRequestFallback>[1], hidden?: ReturnType<typeof cache>,
      global = false) => workspaceRequestFallback(choice, active, new Map(hidden ? [[root.id, hidden]] : []),
      [root.id], request, root.id, global);
    expect(test(source())).toBe(true);
    expect(test(empty, cache())).toBe(true);
    expect(test(empty, cache('/work/bravo'))).toBe(false);
    expect(test(source(), cache('/work/bravo'), true)).toBe(false);
    expect(test(empty, { ...cache('/work/bravo'), workspacePath: choice.workspace })).toBe(false);
    expect(test(empty, { ...cache(), sessionId: child.id })).toBe(false);
    expect(test(empty, { ...cache(), board: { ...source(), activeSession: { ...root, id: 'other' } } })).toBe(false);
    expect(test({ ...source(), sessions: [root] })).toBe(false);
    expect(test(source('/another/alpha'), undefined, true)).toBe(false);
    expect(test({ ...source(), sessions: [root, child, { ...child, parent_id: 'changed' }] })).toBe(false);
  });

  it('prompts on idle events, unknown requests, missing evidence or disabled workspace approval', () => {
    expect(workspaceRequestFallback(choice, source(), new Map(), [], request, root.id, false)).toBe(false);
    for (const invalid of [{ id: '' }, { target: '' }, { session_id: 'orphan' }, { session_id: 'new' }]) {
      expect(workspaceRequestFallback(choice, source(), new Map(), [root.id],
        { ...request, ...invalid }, root.id, false)).toBe(false);
    }
    expect(workspaceRequestFallback({ ...choice, enabled: false }, source(), new Map(),
      [root.id], request, root.id, true)).toBe(false);
  });
});
