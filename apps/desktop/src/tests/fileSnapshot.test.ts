import { describe, expect, it } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { snapshotFile } from '../lib/fileSnapshot';

const ticket = '98765432-1111-4111-8111-111111111111';
const content = 'fn main() { println!("café 🐈"); }\r\n';
const file = (text = content): WorkspaceFileContent => ({
  path: 'src/日本語 工作.rs', dir: 'src', name: '日本語 工作.rs', extension: 'rs', language: 'Rust',
  size: new TextEncoder().encode(text).length, mtime_ms: 1, content: text,
  binary: false, truncated: false, copy_ticket: ticket, outline_ticket: ticket,
});

describe('a source snapshot is display-only', () => {
  it('retains exact Unicode source and labels, dropping native IDs and extra fields', () => {
    const initial = { ...file(), extra: 'private' };
    const copy = snapshotFile(initial, 'none');
    expect(copy).toEqual({
      path: initial.path, name: initial.name, dir: initial.dir, content,
      language: null, extension: null, size: initial.size, mtime_ms: 1, binary: false, truncated: false,
    });
    expect(copy).not.toBe(initial);
    expect(Object.isFrozen(copy)).toBe(true);
    expect(initial.copy_ticket).toBe(ticket);
    expect(JSON.stringify(copy)).not.toContain(ticket);
  });

  it('rejects partial, stale, unowned, mislabeled, non-text or malformed IPC projections', () => {
    for (const invalid of [
      { copy_ticket: undefined }, { copy_ticket: 'legacy' }, { copy_ticket: ' ' + ticket },
      { binary: true }, { truncated: true }, { office: {} }, { size: content.length },
      { path: '../src/file.rs', dir: '../src', name: 'file.rs' },
      { path: 'src/image.png', name: 'image.png' }, { dir: 'lib' }, { name: 'other.rs' },
      { mtime_ms: 0 }, { mtime_ms: Number.NaN }, { content: '' }, file('a\0b'), file('\ud800'),
    ]) expect(snapshotFile({ ...file(), ...invalid } as WorkspaceFileContent, 'none')).toBeNull();
    expect(snapshotFile(file(), 'image')).toBeNull();
  });

  it('honors the native text cap and bounds total mounted rows independently', () => {
    expect(snapshotFile(file('a'.repeat(512 * 1024)), 'none')).not.toBeNull();
    expect(snapshotFile(file('a'.repeat(512 * 1024 + 1)), 'none')).toBeNull();
    expect(snapshotFile(file('a\n'.repeat(8192)), 'none')).not.toBeNull();
    expect(snapshotFile(file('a\n'.repeat(8192) + 'b'), 'none')).toBeNull();
  });
});
