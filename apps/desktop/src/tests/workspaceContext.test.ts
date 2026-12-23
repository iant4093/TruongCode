import { expect, it } from 'vitest';
import type { ReadLocalContext, WorkspaceContextPreview } from '../contract';
import { attachmentPrompt } from '../lib/attachmentMentions';
import {
  matchesWorkspaceAttachment, matchesWorkspacePreview, validWorkspaceLines, workspaceContextEdit,
  workspaceContextError, workspaceMention, workspaceMentionLabel,
} from '../lib/workspaceContext';

const ticket = '0c43c571-ddbb-4753-a1c6-1923b8c8adab';
const path = 'src/report.rs';
const target = { workspace: '/workspace', session_id: null, path, lines: '7-8' };
function file(data: string, name = 'report.rs#7-8'): ReadLocalContext {
  return { name, data, media_type: 'text/plain', size: new TextEncoder().encode(data).length };
}

const valid: WorkspaceContextPreview = { ...target, ticket, file: file('7: こんにちは\n8: hello\n') };

it('recognizes canonical workspace lines without treating a malformed suffix as a whole file', () => {
  expect(workspaceMention('report')).toEqual({ token: 'report', lines: null });
  expect(workspaceMention('report#7-8')).toEqual({ token: 'report', lines: '7-8' });
  expect(workspaceMentionLabel(path, '7-8')).toBe('src/report.rs#7-8');
  for (const spec of ['1', '7-', '7-8', '2-201', '1048576-', '1048575-1048576']) {
    expect(validWorkspaceLines(spec), spec).toBe(true);
  }
  for (const spec of ['', '0', '00', '-1', '1-0', '1-1', '1-201', '1048577', '1.5', '7-#11', '07', '1-02',
    '1-2-', '1 2', '1\n', '\t7', '1--2', '７', '7‐9', '1-1048577']) {
    expect(validWorkspaceLines(spec), spec).toBe(false);
    expect(workspaceMention('report#' + spec)).toBeNull();
  }
});

it('rejects another target, mismatched, unnumbered, malformed or oversized text and raw errors', () => {
  expect(matchesWorkspacePreview(target, valid)).toBe(true);
  expect(matchesWorkspaceAttachment(valid, { ...valid.file })).toBe(true);
  expect(matchesWorkspaceAttachment(valid, { ...valid.file, data: valid.file.data.replace('hello', 'other') })).toBe(false);
  for (const patch of [
    { ticket: 'a' }, { ticket: ticket.replace('-4753', '-2753') }, { path: 'other.rs' }, { lines: '7' },
    { file: { ...valid.file, name: 'other.rs#7-8' } }, { file: { ...valid.file, size: valid.file.data.length } },
    { file: { ...valid.file, media_type: 'text/x-directory-list' as const } },
    { file: { ...valid.file, surprise: 'extra' } }, { file: file('7: こんにちは\n8: hello') },
    { file: file('7: a\n9: b\n') }, { file: file('just whole file\n') }, { file: file('7: a\n8: b\n9: c\n') },
    { file: file('7: \u202eevil\n8: x\n') }, { file: file('7: a\n8: ' + 'é'.repeat(8192) + '\n') },
  ]) expect(matchesWorkspacePreview(target, { ...valid, ...patch })).toBe(false);
  const whole = { ...target, lines: null };
  const limit = file('é'.repeat(32 * 1024), 'report.rs');
  expect(matchesWorkspacePreview(whole, { ...whole, ticket, file: limit })).toBe(true);
  expect(matchesWorkspacePreview(whole, { ...whole, ticket, file: file(limit.data + '1', 'report.rs') })).toBe(false);
  const veto = 'This selection contains protected or unsupported text.';
  expect(workspaceContextError(veto)).toBe(veto);
  expect(workspaceContextError(veto + ' /private/path')).not.toContain('private');
});

it('requires exact open ranges, bounded UTF-8 and native scalar-limited labels', () => {
  const item = { ...target, path: 'src/' + '🌈'.repeat(204), lines: '7-' };
  const label = '🌈'.repeat(200);
  for (const rows of [0, 1, 200, 201]) {
    const text = Array.from({ length: rows }, (_, i) => (7 + i) + ': a\n').join('');
    expect(matchesWorkspacePreview(item, { ...item, ticket, file: file(text, label) })).toBe(rows === 1 || rows === 200);
  }
  const wrong = file('8: other\n', label);
  expect(matchesWorkspacePreview(item, { ...item, ticket, file: wrong })).toBe(false);
});

it('links just the reviewed mention, preserving ordinary mentions and earlier tray links across the edit', () => {
  const text = '@re @src/report.rs#7-8 @old';
  const old = { ...file('other', 'old'), id: 'old', mentions: [{ start: text.indexOf('@old'), label: 'old' }] };
  const edit = workspaceContextEdit(text, { start: 0, end: 3 }, [old, { ...valid.file, id: 'new' }], 'src/report.rs#7-8')!;
  expect(edit.value).toBe('@src/report.rs#7-8  @src/report.rs#7-8 @old');
  expect(attachmentPrompt(edit.value, edit.attachments)).toBe(
    '@src/report.rs#7-8 [local context 2 of 2, file]  @src/report.rs#7-8 @old [local context 1 of 2, file]');
});
