import { expect, it } from 'vitest';
import type { PendingAttachment } from '../lib/attachments';
import { applyMention } from '../lib/composer';
import { fileMentionEdit, firstFileIndices, mentionablePath } from '../lib/fileMention';

it('keeps the exact spelling of an @ completion, rejecting unsafe and ambiguous paths', () => {
  for (const path of ['src/app.ts', 'Manual v2/Local notes.txt', 'Data/設計.md', 'apps/@scope/file#L4', '📁/file']) {
    expect(mentionablePath(path)).toBe(true);
    const edit = fileMentionEdit('before after', 7, path, []);
    const completion = applyMention('before after', { start: 7, end: 7 }, path);
    expect(edit).toMatchObject({ value: completion.value, text: '@' + path + ' ', attachments: [] });
    expect(edit?.selection).toEqual({ start: 9 + path.length, end: 9 + path.length });
  }
  for (const path of ['', '/', '.', './foo', '../foo', 'a/../b', '.. /file', 'a//b', 'a/b/', ' a', 'a ',
    'file:foo', 'a:b', 'C:\\a', 'C:/a', '\\\\host\\share', 'a\\b', 'https://example.org', '/usr/demo',
    'a\n/goal', 'a\r', 'a\0b', 'a\tb', 'a\u2028b', 'a\u202eb', 'a\u200bb', 'a\ud801', 'f'.repeat(4097)]) {
    expect(mentionablePath(path), path).toBe(false);
    expect(fileMentionEdit('', 0, path, [])).toBeNull();
  }
});

it('preserves linked attachments, selection text and Unicode code points', () => {
  const file: PendingAttachment = {
    id: 'stored', data: 'fixture', size: 11, media_type: 'application/pdf', name: 'menu.pdf',
    mentions: [{ start: 3, label: 'menu.pdf' }],
  };
  const draft = '🌐 @menu.pdf';
  for (const at of [-1, 1, 1.5, 4, draft.length - 1, Infinity, draft.length + 1]) {
    expect(fileMentionEdit(draft, at, 'src/app.ts', [file])).toBeNull();
  }
  const next = fileMentionEdit(draft, 3, 'README.md', [file]);
  expect(next?.value).toBe('🌐 @README.md @menu.pdf');
  expect(next?.attachments).toEqual([{ ...file, mentions: [{ start: 14, label: 'menu.pdf' }] }]);
  expect(file.mentions).toEqual([{ start: 3, label: 'menu.pdf' }]);
  expect(fileMentionEdit(draft, draft.length, 'README.md', [file])?.value).toBe(draft + ' @README.md ');
});

it('indexes the first visible Review row once per path, including duplicate old identities', () => {
  const files = [{ path: 'src/a' }, { path: 'src/b' }, { path: 'src/a' }, { path: '__proto__' }];
  const index = firstFileIndices(files);
  expect(index.size).toBe(3);
  for (const { path } of files) expect(index.get(path)).toBe(files.findIndex((row) => row.path === path));
  expect(index.has('missing')).toBe(false);
});
