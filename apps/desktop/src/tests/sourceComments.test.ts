// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import type { WorkspaceFileContent } from '../contract';
import { splitFileLines } from '../lib/files';
import {
  MAX_FILE_CONTEXT_CHARS, MAX_QUOTES, addMessageQuote, composePromptWithQuotes,
} from '../lib/messageQuotes';
import { MAX_REVIEW_COMMENTS } from '../lib/reviewComments';
import {
  SOURCE_COMMENTS_KEY, adoptSourceComments, commentsForChat, commentsForSource, currentSourceComment,
  loadSourceComments, replaceSourceComments, saveSourceComments, sourceCommentQuote,
  sourceFingerprint, verifiesSourceComment, verifiesSourceQuote, type SourceComment, type StoredSourceComment,
} from '../lib/sourceComments';

const owner = { workspace: '/projects/demo', session: 'session-a', path: 'src/app.ts' };
const note: SourceComment = { id: '1'.repeat(32), fingerprint: '2'.repeat(64), first: 2, last: 3, body: 'Read this.' };
const row: StoredSourceComment = { ...note, ...owner };
const file: WorkspaceFileContent = {
  name: 'app.ts', path: owner.path, dir: 'src', extension: 'ts', language: 'TypeScript', mtime_ms: 12,
  content: 'header\r\n  keep spacing  \r\n\tmore\r\ntail', size: 42, truncated: false, binary: false,
};
const lines = splitFileLines(file.content);

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
});

it('requires the entire exact workspace, chat and path, including native Windows roots', () => {
  const notes = [row, { ...row, workspace: 'C:\\repo\\demo', id: '3'.repeat(32) }];
  expect(commentsForSource(notes, owner)).toEqual([row]);
  expect(commentsForSource(notes, notes[1])).toEqual([notes[1]]);
  for (const where of [
    { workspace: '/personal/demo' }, { workspace: 'D:\\repo\\demo' }, { session: 'session-b' },
    { path: 'src/other.ts' }, { session: null },
  ]) expect(commentsForSource(notes, { ...owner, ...where })).toEqual([]);
  expect(replaceSourceComments(notes, owner, [])).toEqual([notes[1]]);
});

it('keeps drafts transient and adopts only notes for the verified workspace', () => {
  const draft = { ...row, session: null, id: '4'.repeat(32) };
  const other = { ...draft, workspace: '/other/demo', id: '5'.repeat(32) };
  const notes = [row, draft, other];
  expect(saveSourceComments(notes)).toBe(true);
  expect(loadSourceComments()).toEqual([row]);
  expect(adoptSourceComments(notes, owner.workspace, 'new')).toBe(notes);
  const moved = adoptSourceComments(notes, owner.workspace, 'session-b');
  expect(moved).toEqual([row, { ...draft, session: 'session-b' }, other]);
  expect(saveSourceComments(moved)).toBe(true);
  expect(loadSourceComments()).toEqual(moved.slice(0, 2));
  expect(saveSourceComments([other])).toBe(true);
  expect(localStorage.getItem(SOURCE_COMMENTS_KEY)).toBeNull();
});

it('groups only exact chat comments by validated path and line without reordering storage', () => {
  const other = { ...row, path: 'test/雪 check.ts' };
  const earlier = { ...row, first: 1, last: 1 };
  const draft = { ...row, session: null };
  const windows = { ...row, workspace: 'C:\\work' };
  const rows = [other, draft, windows, { ...row, session: 'different' }, row, earlier,
    ...['../outside', '/outside', 'src/\u202epath.ts', 'C:\\file'].map(path => ({ ...row, path }))];
  expect(commentsForChat(rows, owner.workspace, owner.session)).toEqual([earlier, row, other]);
  expect(commentsForChat(rows, owner.workspace, null)).toEqual([draft]);
  expect(commentsForChat(rows, windows.workspace, owner.session)).toEqual([windows]);
  expect(rows[0]).toBe(other);
});

it('verifies a complete fresh comment location independently of the attachment limit', async () => {
  const content = 'a\r\n' + '🙂'.repeat(20_000) + '\nnext';
  const source = { ...file, content, size: new TextEncoder().encode(content).length };
  const saved = { ...row, fingerprint: await sourceFingerprint(source) };
  expect(await verifiesSourceComment(source, saved)).toBe(true);
  expect(sourceCommentQuote(saved, saved.fingerprint, source, splitFileLines(content))).toMatch(/exceed/);
  expect(await verifiesSourceComment(source, { ...saved, last: 4 })).toBe(false);
  expect(await verifiesSourceComment(source, { ...saved, fingerprint: 'live-' + row.id })).toBe(false);
  expect(await verifiesSourceComment({ ...source, content: content.replace('a', 'b') }, saved)).toBe(false);
  for (const changed of [{ ...source, name: 'other' }, { ...source, path: 'other/app.ts', dir: 'other' },
    { ...source, binary: true }, { ...source, truncated: true }, { ...source, size: content.length }]) {
    expect(await verifiesSourceComment(changed, { ...saved, fingerprint: await sourceFingerprint(changed) })).toBe(false);
  }
});

it('writes only validated fields, skips corrupt rows, limits the allocation and handles storage failure', () => {
  const untrusted = { ...row, source: file.content, preview: lines[1] };
  expect(saveSourceComments([untrusted])).toBe(true);
  const encoded = localStorage.getItem(SOURCE_COMMENTS_KEY)!;
  expect(encoded).not.toContain('keep spacing');
  expect(JSON.parse(encoded)).toEqual([row]);
  const invalid = [null, false, '', 42, { ...row, path: '../wrong' }, { ...row, session: null },
    { ...row, id: '<tag>' }, { ...row, first: 0 }, { ...row, fingerprint: 'short' },
    { ...row, last: 1 }, { ...row, last: 2.5 }, { ...row, body: ' ' }, { ...row, body: 'z'.repeat(4_001) }];
  localStorage.setItem(SOURCE_COMMENTS_KEY, JSON.stringify([...invalid, untrusted, untrusted]));
  expect(loadSourceComments()).toEqual([row]);
  for (const value of ['{', 'false', '{}', ' '.repeat(1024 * 1024) + encoded]) {
    localStorage.setItem(SOURCE_COMMENTS_KEY, value);
    expect(loadSourceComments()).toEqual([]);
  }
  expect(replaceSourceComments([], owner, [note, note])).toMatch(/already exists/);
  const many = Array.from({ length: MAX_REVIEW_COMMENTS + 1 }, (_, i) => ({ ...note, id: i.toString().padStart(32, '0') }));
  expect(replaceSourceComments([], owner, many)).toMatch(/storage is full/);
  expect(saveSourceComments(many.map((item) => ({ ...item, ...owner })))).toBe(false);
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('Storage full'); });
  expect(saveSourceComments([row])).toBe(false);
});

it('rejects equal-size rewrites, shifted repeated lines and partial final lines, regardless of mtime', async () => {
  const fingerprint = await sourceFingerprint(file);
  const saved = { ...note, fingerprint };
  expect(fingerprint).toMatch(/^[a-f0-9]{64}$/);
  expect(currentSourceComment(saved, await sourceFingerprint({ ...file }), file, lines)).toBe(true);
  for (const changed of [
    { ...file, content: file.content.replace('more', 'less') },
    { ...file, content: file.content.replace('header', 'heade\n') },
    { ...file, truncated: true },
    { ...file, size: file.size + 1 },
  ]) {
    const next = await sourceFingerprint(changed);
    expect(currentSourceComment(saved, next, changed, splitFileLines(changed.content))).toBe(false);
    expect(sourceCommentQuote(saved, next, changed, lines)).toMatch(/File changed/);
  }
  expect(currentSourceComment({ ...saved, last: 4 }, fingerprint, { ...file, truncated: true }, lines)).toBe(false);
  expect(currentSourceComment(saved, null, file, lines)).toBe(false);
});

it('verifies a staged comment against the full preview and its exact normalized quote', async () => {
  const original = { ...row, fingerprint: await sourceFingerprint(file) };
  const draft = sourceCommentQuote(original, original.fingerprint, file, lines);
  if (typeof draft === 'string') throw new Error(draft);
  const [quote] = addMessageQuote([], draft, { id: 'q' }).quotes;
  expect(await verifiesSourceQuote(file, original, quote)).toBe(true);
  expect(await verifiesSourceQuote({ ...file, mtime_ms: 99 }, original, quote)).toBe(true);
  for (const changed of [
    { ...file, name: 'different.ts' }, { ...file, dir: 'elsewhere' }, { ...file, binary: true },
    { ...file, content: file.content.replace('header', 'HEADER') },
    { ...file, size: file.size + 1 }, { ...file, truncated: true },
  ]) {
    expect(await verifiesSourceQuote(changed, original, quote)).toBe(false);
  }
  for (const changed of [
    { ...original, body: 'Modified' }, { ...original, first: 1 }, { ...original, last: 4 },
    { ...original, path: 'elsewhere/app.ts' }, { ...original, fingerprint: 'live-' + '1'.repeat(32) },
  ]) {
    expect(await verifiesSourceQuote(file, changed, quote)).toBe(false);
  }
  expect(await verifiesSourceQuote(file, original, { ...quote, text: 'Edited' })).toBe(false);
  expect(await verifiesSourceQuote(file, original, { ...quote, detail: 'other.ts:2-3' })).toBe(false);
});

it('verifies the literal filename of a staged note even when a sibling differs by one space', async () => {
  const name = 'route  2\u00a0🦊.ts';
  const source = { ...file, name, path: 'src/' + name };
  const saved = { ...row, path: source.path, fingerprint: await sourceFingerprint(source) };
  const draft = sourceCommentQuote(saved, saved.fingerprint, source, lines);
  if (typeof draft === 'string') throw new Error(draft);
  const quote = addMessageQuote([], draft, { id: 'note' }).quote!;
  expect(quote.detail).toBe(source.path + ':2-3');
  expect(quote.text).toBe('  keep spacing  \n\tmore\nComment: Read this.');
  expect(await verifiesSourceQuote(source, saved, quote)).toBe(true);
  expect(await verifiesSourceQuote(source, saved, { ...quote, detail: 'src/route 2 🦊.ts:2-3' })).toBe(false);
});

it('requires manual reattachment in another preview when the webview cannot hash a file', async () => {
  vi.stubGlobal('crypto', { getRandomValues: crypto.getRandomValues.bind(crypto) });
  const first = await sourceFingerprint(file);
  expect(first).toMatch(/^live-/);
  expect(first).not.toBe(await sourceFingerprint(file));
});

it('retains indentation, blank lines and the user note in a single deduplicated source quote', () => {
  const input = { ...note, body: 'Why here?\n\n  More detail' };
  const draft = sourceCommentQuote(input, input.fingerprint, file, lines);
  if (typeof draft === 'string') throw new Error(draft);
  const result = addMessageQuote([], draft, { id: 'card' });
  expect(composePromptWithQuotes('Explain', result.quotes)).toBe(
    'Quoted context:\n> [File comment · src/app.ts:2-3]   keep spacing  \n> \tmore\n> Comment: Why here?\n>\n>   More detail\n\nExplain',
  );
  expect(addMessageQuote(result.quotes, draft, { id: 'duplicate' }).reason).toBe('duplicate');
  const full = Array.from({ length: MAX_QUOTES }, (_, i) => ({ ...draft, id: String(i), text: 'elsewhere' }));
  expect(addMessageQuote(full, draft, { id: 'extra' }).reason).toBe('limit');
});

it('keeps the full path and long source together or refuses an over-limit attachment', () => {
  const long = { ...file, path: 'dir/'.repeat(100) + 'file.ts', content: '📚'.repeat(3_000) };
  const comment = { ...note, first: 1, last: 1 };
  const draft = sourceCommentQuote(comment, note.fingerprint, long, [long.content]);
  if (typeof draft === 'string') throw new Error(draft);
  expect(draft.detail).toMatch(/file.ts:1$/);
  const prompt = composePromptWithQuotes('Check', addMessageQuote([], draft, { id: 'long' }).quotes);
  expect(prompt).toContain(long.path + ':1');
  expect(prompt).toContain(long.content);
  expect(prompt).toContain(note.body);
  const oversized = 'x'.repeat(MAX_FILE_CONTEXT_CHARS);
  expect(sourceCommentQuote(comment, note.fingerprint, { ...long, content: oversized }, [oversized])).toMatch(/12,000/);
});
