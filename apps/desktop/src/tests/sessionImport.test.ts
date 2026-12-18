// @vitest-environment jsdom
// T58: contract-level wire shape for redo + session import — `redoSnapshot`
// forwards the optional session id with the same `{ sessionId }` argument as
// undo, `importSessionFile` forwards the picked absolute path to the host
// command, `pickSessionImportPath` opens the native single-select `.json`
// dialog with the documented filters, and the success toast copy is pure.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn(), save: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import {
  importSessionFile,
  pickSessionImportPath,
  redoSnapshot,
  undoSnapshot,
  type UndoResult,
} from '../contract';
import { sessionImportSuccessToast } from '../lib/sessionExport';

function setTauri(present: boolean): void {
  const target = window as unknown as Record<string, unknown>;
  if (present) {
    target.__TAURI_INTERNALS__ = {};
  } else {
    delete target.__TAURI_INTERNALS__;
  }
}

beforeEach(() => {
  vi.mocked(invoke).mockReset();
  vi.mocked(open).mockReset();
  setTauri(true);
});

afterEach(() => {
  setTauri(false);
});

describe('redoSnapshot / undoSnapshot wire shape', () => {
  const result: UndoResult = {
    session_id: 's1',
    snapshot_id: 'snap-1',
    restored_files: ['src/app.ts'],
    undo_available: 2,
    redo_available: 1,
  };

  it('invokes redo_snapshot with the active-session null and returns the stack-depth result', async () => {
    vi.mocked(invoke).mockResolvedValue(result);
    await expect(redoSnapshot()).resolves.toEqual(result);
    expect(invoke).toHaveBeenCalledWith('redo_snapshot', { sessionId: null });
  });

  it('forwards an explicit session id for redo and undo', async () => {
    vi.mocked(invoke).mockResolvedValue(result);
    await expect(redoSnapshot('session-42')).resolves.toEqual(result);
    expect(invoke).toHaveBeenCalledWith('redo_snapshot', { sessionId: 'session-42' });
    await undoSnapshot('session-42');
    expect(invoke).toHaveBeenCalledWith('undo_snapshot', { sessionId: 'session-42' });
    await undoSnapshot();
    expect(invoke).toHaveBeenCalledWith('undo_snapshot', { sessionId: null });
  });

  it('surfaces the clean empty-redo rejection', async () => {
    vi.mocked(invoke).mockRejectedValue('Nothing to redo.');
    await expect(redoSnapshot('session-42')).rejects.toBe('Nothing to redo.');
  });
});

describe('importSessionFile / pickSessionImportPath', () => {
  const snapshot = {
    workspace_path: '/work/aurora',
    model_id: 'model-1',
    mode: 'build',
    busy: false,
    session: { id: 'new-session' },
    sessions: [],
    messages: [],
  };

  it('invokes import_session_file with the picked absolute path and resolves the snapshot', async () => {
    vi.mocked(invoke).mockResolvedValue(snapshot);
    await expect(importSessionFile('/tmp/exports/thread.json')).resolves.toEqual(snapshot);
    expect(invoke).toHaveBeenCalledWith('import_session_file', {
      path: '/tmp/exports/thread.json',
    });
  });

  it('uses a distinct OpenCode text picker and sends an explicit format flag only on request', async () => {
    const path = '/tmp/exports/opencode.json';
    vi.mocked(open).mockResolvedValue(path);
    vi.mocked(invoke).mockResolvedValue(snapshot);
    await expect(pickSessionImportPath(true)).resolves.toBe(path);
    expect(open).toHaveBeenCalledWith({
      title: 'Import OpenCode conversation (text only)',
      multiple: false,
      directory: false,
      filters: [{ name: 'JSON', extensions: ['json'] }],
    });
    await expect(importSessionFile(path, true)).resolves.toEqual(snapshot);
    expect(invoke).toHaveBeenLastCalledWith('import_session_file', { path, fromOpencode: true });
    await importSessionFile(path);
    expect(invoke).toHaveBeenLastCalledWith('import_session_file', { path });
  });

  it('opens a native single-select .json picker for import', async () => {
    vi.mocked(open).mockResolvedValue('/tmp/exports/thread.json');
    await expect(pickSessionImportPath()).resolves.toBe('/tmp/exports/thread.json');
    expect(open).toHaveBeenCalledWith({
      title: 'Import session JSON',
      multiple: false,
      directory: false,
      filters: [{ name: 'JSON', extensions: ['json'] }],
    });
  });

  it('treats cancel and empty selections as a silent no-op', async () => {
    vi.mocked(open).mockResolvedValue(null);
    await expect(pickSessionImportPath()).resolves.toBeNull();
    vi.mocked(open).mockResolvedValue('');
    await expect(pickSessionImportPath()).resolves.toBeNull();
    vi.mocked(open).mockResolvedValue('   ');
    await expect(pickSessionImportPath()).resolves.toBeNull();
  });

  it('returns null outside Tauri without calling the dialog plugin', async () => {
    setTauri(false);
    await expect(pickSessionImportPath()).resolves.toBeNull();
    expect(open).not.toHaveBeenCalled();
  });

  it('rejects when the native dialog itself fails so the caller can toast it', async () => {
    vi.mocked(open).mockRejectedValue(new Error('dialog failed'));
    await expect(pickSessionImportPath()).rejects.toThrow('dialog failed');
  });
});

describe('sessionImportSuccessToast', () => {
  it('names the imported thread and pluralizes the message count', () => {
    expect(sessionImportSuccessToast('Release plan', 0)).toBe(
      'Imported “Release plan” (0 messages).',
    );
    expect(sessionImportSuccessToast('Release plan', 1)).toBe(
      'Imported “Release plan” (1 message).',
    );
    expect(sessionImportSuccessToast('Release plan', 4)).toBe(
      'Imported “Release plan” (4 messages).',
    );
  });

  it('trims the title, falls back to Untitled and clamps the count', () => {
    expect(sessionImportSuccessToast('  spaced  ', 2)).toBe('Imported “spaced” (2 messages).');
    expect(sessionImportSuccessToast('   ', 2)).toBe('Imported “Untitled” (2 messages).');
    expect(sessionImportSuccessToast('x', -3)).toBe('Imported “x” (0 messages).');
    expect(sessionImportSuccessToast('x', 2.9)).toBe('Imported “x” (2 messages).');
  });
});
