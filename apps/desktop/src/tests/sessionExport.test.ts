// Pure helpers behind "Save session JSON…" (T20): deterministic safe default
// filename from the session title, workspace-rooted default path, saved-toast
// basename. The native save dialog + Rust atomic write are covered by QA and
// the desktop host tests.
import { describe, expect, it } from 'vitest';
import { session } from './fixtures';
import {
  SESSION_EXPORT_NAME_MAX_CHARS,
  defaultSessionExportPath,
  exportPathBasename,
  openCodeExportTarget,
  sessionExportFilename,
  sessionExportSavedToast,
  withSessionExport,
} from '../lib/sessionExport';

it('binds OpenCode export to the visible chat, including exact creation, workspace and unique root', () => {
  const active = session();
  const workspacePath = '/work/demo';
  const board = { activeSession: active, activeSessionId: active.id, workspacePath, sessions: [active], turns: [] };
  const origin = { sessionId: active.id, createdAt: active.created_at, workspacePath };
  const state = { board, sessionUi: { hidden: [], archived: [] }, pendingDelete: null, overview: null };
  const recent = { ...active, workspace_path: workspacePath };
  expect(openCodeExportTarget(state, origin)).toEqual({
    sessionId: active.id, createdAt: active.created_at, workspace: workspacePath,
  });
  expect(openCodeExportTarget(state, null)).toBeNull();
  for (const update of [
    { workspacePath: '/work/other' }, { sessions: [] }, { sessions: [active, active] }, { activeSession: null },
    { activeSession: session({ created_at: active.created_at + 1 }) }, { activeSessionId: null },
    { sessions: [session({ parent_id: active.id })] }, { activeSession: session({ parent_id: active.id }) },
  ]) {
    expect(openCodeExportTarget({ ...state, board: { ...board, ...update } }, origin)).toBeNull();
  }
  for (const change of [
    { sessionUi: { archived: [active.id], hidden: [] } }, { sessionUi: { hidden: [active.id], archived: [] } },
    { pendingDelete: { hiddenIds: [active.id] } }, { overview: { sessions: [recent, recent] } },
    { overview: { sessions: [{ ...recent, workspace_path: '/work/other' }] } },
  ]) {
    expect(openCodeExportTarget({ ...state, ...change }, origin)).toBeNull();
  }
});

describe('sessionExportFilename', () => {
  it('derives a deterministic "<title>.json" default filename', () => {
    expect(sessionExportFilename('Harden the AgentRunner shutdown')).toBe(
      'Harden the AgentRunner shutdown.json',
    );
    expect(sessionExportFilename('  Fix CI  ')).toBe('Fix CI.json');
    expect(sessionExportFilename('')).toBe('session.json');
    expect(sessionExportFilename('   ')).toBe('session.json');
    expect(sessionExportFilename('...')).toBe('session.json');
  });

  it('neutralizes path separators, parent refs, control and reserved characters', () => {
    for (const title of [
      '../../etc/passwd',
      'C:\\Users\\ian\\secret',
      'a/b\\c:d*e?f"g<h>i|j',
      'line\nbreak\tand\u0000null',
      '..',
    ]) {
      const name = sessionExportFilename(title);
      expect(name.endsWith('.json'), title).toBe(true);
      expect(name).not.toMatch(/[\\/:*?"<>|\u0000-\u001f]/);
      expect(name).not.toContain('..');
      expect(name.startsWith('.')).toBe(false);
    }
    expect(sessionExportFilename('../../etc/passwd')).toBe('etc passwd.json');
    expect(sessionExportFilename('a/b\\c:d*e?f"g<h>i|j')).toBe('a b c d e f g h i j.json');
  });

  it('prefixes Windows device names and keeps Unicode titles', () => {
    expect(sessionExportFilename('CON')).toBe('session-CON.json');
    expect(sessionExportFilename('nul')).toBe('session-nul.json');
    expect(sessionExportFilename('com1')).toBe('session-com1.json');
    expect(sessionExportFilename('console')).toBe('console.json');
    expect(sessionExportFilename('Café ☕ notes')).toBe('Café ☕ notes.json');
  });

  it('caps the stem at 80 code points and strips trailing dots/spaces', () => {
    const long = 'a'.repeat(120);
    const name = sessionExportFilename(long);
    expect(name).toBe(`${'a'.repeat(SESSION_EXPORT_NAME_MAX_CHARS)}.json`);
    expect(Array.from(name.replace(/\.json$/, ''))).toHaveLength(SESSION_EXPORT_NAME_MAX_CHARS);
    expect(sessionExportFilename(`${'b'.repeat(79)}. .`)).toBe(`${'b'.repeat(79)}.json`);
    const emoji = sessionExportFilename('😀'.repeat(100));
    expect(Array.from(emoji.replace(/\.json$/, ''))).toHaveLength(SESSION_EXPORT_NAME_MAX_CHARS);
  });
});

describe('defaultSessionExportPath', () => {
  it('places the default filename inside the current workspace', () => {
    expect(defaultSessionExportPath('/Users/ian/work/tc', 'Fix CI')).toBe(
      '/Users/ian/work/tc/Fix CI.json',
    );
    expect(defaultSessionExportPath('/Users/ian/work/tc/', 'Fix CI')).toBe(
      '/Users/ian/work/tc/Fix CI.json',
    );
    expect(defaultSessionExportPath('/Users/ian/work/tc///', 'Fix CI')).toBe(
      '/Users/ian/work/tc/Fix CI.json',
    );
  });

  it('falls back to the bare filename without a workspace, and keeps root paths valid', () => {
    expect(defaultSessionExportPath('', 'Fix CI')).toBe('Fix CI.json');
    expect(defaultSessionExportPath('   ', '')).toBe('session.json');
    expect(defaultSessionExportPath('/', 'Fix CI')).toBe('/Fix CI.json');
  });
});

describe('exportPathBasename / sessionExportSavedToast', () => {
  it('extracts the final segment for POSIX and Windows paths', () => {
    expect(exportPathBasename('/tmp/exports/thread.json')).toBe('thread.json');
    expect(exportPathBasename('C:\\Users\\ian\\thread.json')).toBe('thread.json');
    expect(exportPathBasename('thread.json')).toBe('thread.json');
  });

  it('names the saved file in the success toast', () => {
    expect(sessionExportSavedToast('/tmp/exports/Harden the runner.json')).toBe(
      'Session JSON saved to Harden the runner.json.',
    );
    expect(sessionExportSavedToast('C:\\exports\\thread.json')).toBe(
      'Session JSON saved to thread.json.',
    );
  });
});

describe('native Markdown transcript', () => {
  it('identifies the selected file without showing the full directory', () => {
    expect(sessionExportSavedToast('C:\\Private\\Answer.md', 'markdown')).toBe('Markdown saved to Answer.md.');
  });

  it('serializes JSON and Markdown saves per session through cancellation and failure', async () => {
    const pending = new Set<string>();
    const calls: string[] = [];
    let dismiss = () => {};
    const modal = new Promise<void>((resolve) => { dismiss = resolve; });
    const first = withSessionExport(pending, 'a', async () => { calls.push('a-json'); await modal; });
    await withSessionExport(pending, 'a', async () => { calls.push('a-md'); });
    await withSessionExport(pending, 'b', async () => { calls.push('b-md'); });
    expect(calls).toEqual(['a-json', 'b-md']);
    expect([...pending]).toEqual(['a']);
    dismiss();
    await first;
    await expect(withSessionExport(pending, 'a', async () => { throw new Error('busy'); })).rejects.toThrow('busy');
    await withSessionExport(pending, 'a', async () => { calls.push('a-md'); });
    expect(calls).toEqual(['a-json', 'b-md', 'a-md']);
    expect(pending.size).toBe(0);
  });
});
