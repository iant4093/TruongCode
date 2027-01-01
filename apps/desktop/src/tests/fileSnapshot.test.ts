import { describe, expect, it } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { completeSourceLines, requestedSourceLine } from '../lib/sourceRanges';
import { requestedSnapshotLine, snapshotFile, snapshotLineCount } from '../lib/fileSnapshot';

const ticket = '98765432-1111-4111-8111-111111111111';
const content = 'fn main() { println!("café 🐈"); }\r\n';
const file = (text = content): WorkspaceFileContent => ({
  path: 'src/日本語 工作.rs', dir: 'src', name: '日本語 工作.rs', extension: 'rs', language: 'Rust',
  size: new TextEncoder().encode(text).length, mtime_ms: 1, content: text,
  binary: false, truncated: false, copy_ticket: ticket, outline_ticket: ticket,
});

it('keeps live line addresses independent of the snapshot rendering budget', () => {
  const content = '\r\n'.repeat(12_000) + 'last';
  expect(completeSourceLines(content, false)).toBe(12_001);
  expect(completeSourceLines(content, true)).toBe(12_000);
  expect(completeSourceLines(content + '\n', true)).toBe(12_001);
  expect(completeSourceLines('', false)).toBe(1);
  expect(completeSourceLines('', true)).toBe(0);
  expect(requestedSourceLine('12001', 12_001)).toBe(12_001);
  expect(requestedSourceLine('12001', 12_000)).toBeNull();
  expect(requestedSourceLine('1', Number.MAX_SAFE_INTEGER + 1)).toBeNull();
  expect(requestedSourceLine('0', 1)).toBeNull();
  expect(requestedSourceLine('12001\n', 12_001)).toBeNull();
  expect(requestedSnapshotLine('12001', 12_001)).toBeNull();
  expect(snapshotFile(file(content), 'none')).toBeNull();
});

describe('a source snapshot is display-only', () => {
  it('accepts only a complete decimal line in the visible source without phantom final rows', () => {
    expect(snapshotLineCount('one\r\ntwo\nthree\n')).toBe(3);
    expect(snapshotLineCount('\n\n')).toBe(2);
    expect(snapshotLineCount('one')).toBe(1);
    expect(requestedSnapshotLine('3', 3)).toBe(3);
    expect(requestedSnapshotLine('8192', 8192)).toBe(8192);
    expect(requestedSnapshotLine('1', 8193)).toBeNull();
    for (const text of ['0', '', '4', ' 1', '1\n', '+1', '02', '1e0', '1x', '2:1', '1.0', '1\r2', '９']) {
      expect(requestedSnapshotLine(text, 3), text).toBeNull();
    }
  });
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
