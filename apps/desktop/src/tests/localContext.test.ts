import { expect, it, vi } from 'vitest';
import type { ReadLocalContext } from '../contract';
import { contextPageOffsets } from '../components/AttachmentContext';
import { attachmentChoices, attachmentPrompt } from '../lib/attachmentMentions';
import {
  attachmentInputs, ATTACHMENT_ERRORS, MAX_TOTAL_ATTACHMENT_BYTES, stageAttachmentFiles, stageAttachments,
  stageLocalContext, type PendingContext, type PendingDocument,
} from '../lib/attachments';
import { mediaConflict, reviewMedia, stagedMedia } from '../lib/inputMedia';
import { requestAttachments } from '../lib/ledger';
import {
  canReadTextDrop, contextError, CONTEXT_ERRORS, contextPickError, MAX_CONTEXT_BYTES, readTextDrop,
} from '../lib/localContext';
import { keepRejectedDraft, ownsRejectedDraft, rejectedDraft, sameSubmission } from '../lib/sendRecovery';

const bytes = (data: string) => new TextEncoder().encode(data);
const context = (data: string, directory = false): ReadLocalContext => ({
  name: directory ? 'docs' : 'report.txt', media_type: directory ? 'text/x-directory-list' : 'text/plain',
  data, size: bytes(data).byteLength,
});
const pending = (data: string, directory = false): PendingContext => ({ id: 'context', ...context(data, directory) });
const drop = (data: Uint8Array, name = 'report.txt', type = 'text/plain') => {
  const arrayBuffer = vi.fn(async () => data.buffer);
  return { name, type, size: data.byteLength, arrayBuffer } as unknown as File;
};

it('keeps exact UTF-8, checks bytes and refuses binary or mislabeled media', async () => {
  const data = '\ufeff  文字\t🙂\r\n  ';
  expect(await readTextDrop(drop(bytes(data)), MAX_CONTEXT_BYTES)).toEqual(context(data));
  expect(contextError(context(data), false)).toBeUndefined();
  expect(contextError({ ...context(data), size: data.length }, false)).toBe(CONTEXT_ERRORS.file);
  for (const body of ['', ' \n\t', '%PDF-1.7', 'GIF89a', 'RIFF0000WEBP', '\ud800', 'a\u0000b', 'a\u001bb']) {
    expect(contextError(context(body), false)).toBe(CONTEXT_ERRORS.file);
  }
  for (const name of ['../file', 'a\\b', 'C:/secret', '\u202edoc', '.', '..', 'a'.repeat(201)]) {
    expect(contextError({ ...context(data), name }, false)).toBe(CONTEXT_ERRORS.file);
  }
  expect(await readTextDrop(drop(new Uint8Array([0xc0, 0x80])), MAX_CONTEXT_BYTES)).toBe(CONTEXT_ERRORS.file);
  for (const [name, type] of [['file.pdf', 'text/plain'], ['file.txt', 'image/png'], ['file.png', ''],
    ['file.txt', 'application/pdf'], ['photo.svg', 'text/plain'], ['song.mp3', 'audio/mpeg']]) {
    expect(canReadTextDrop(drop(bytes('text'), name, type))).toBe(false);
  }
  expect(canReadTextDrop(drop(bytes('const x = 1'), 'entry.ts', 'video/mp2t'))).toBe(true);
  expect(canReadTextDrop(drop(bytes('source'), 'movie.m2t', 'video/mp2t'))).toBe(false);
  expect(contextPickError('Contains /private/data')).not.toContain('private');
  expect(contextPickError(CONTEXT_ERRORS.busy)).toBe(CONTEXT_ERRORS.busy);
});

it('preserves native directory order and rejects hidden, nested, duplicate or oversized listings', () => {
  const listing = context('Document.txt\nassets/\n\ue000\n🙂', true);
  expect(contextError(listing, true)).toBeUndefined();
  expect(contextError(listing, false)).toBe(CONTEXT_ERRORS.file);
  expect(contextError(context('text'), true)).toBe(CONTEXT_ERRORS.directory);
  expect(contextError(context('(no visible entries)', true), true)).toBeUndefined();
  const many = Array.from({ length: 1000 }, (_, index) => String(index).padStart(4, '0')).join('\n');
  expect(contextError(context(many, true), true)).toBeUndefined();
  for (const body of ['.env', 'a\n.hidden', 'a\nb/c', '/x', 'a\\b', 'a\na', 'b\na', 'a\n',
    'a\r\nb', 'a\u200db', '🙂\n\ue000', many + '\n1000']) {
    expect(contextError(context(body, true), true)).toBe(CONTEXT_ERRORS.directory);
  }
});

it('enforces combined text, attachment and total limits in either staging order without reading over budget', async () => {
  const exact = pending('é'.repeat(MAX_CONTEXT_BYTES / 2));
  expect(contextError(exact, false)).toBeUndefined();
  const incoming = drop(bytes('next'));
  const extra = await stageAttachmentFiles([exact], [incoming], String, true);
  expect(extra.errors).toEqual([CONTEXT_ERRORS.size]);
  expect(incoming.arrayBuffer).not.toHaveBeenCalled();
  expect(stageLocalContext([exact], context('assets/', true), true, () => 'x').errors).toEqual([CONTEXT_ERRORS.size]);
  const pdf: PendingDocument = {
    id: 'file', name: 'example.pdf', media_type: 'application/pdf', data: 'AA==', size: 10 * 1024 * 1024,
  };
  expect(pdf.size * 2).toBe(MAX_TOTAL_ATTACHMENT_BYTES);
  expect(stageLocalContext([pdf, pdf], exact, false, () => 'x').errors).toEqual([ATTACHMENT_ERRORS.totalTooLarge]);
  expect(stageAttachments([exact, pdf], [pdf], String).errors).toEqual([ATTACHMENT_ERRORS.totalTooLarge]);
  const eight = Array.from({ length: 8 }, () => pending('a'));
  expect(stageLocalContext(eight, pending('b'), false, () => 'x').errors).toEqual([ATTACHMENT_ERRORS.tooMany]);
  expect(stageAttachments(eight, [pdf], String).errors).toEqual([ATTACHMENT_ERRORS.tooMany]);
  const text = drop(bytes('source'), 'source.rs', '');
  const staged = await stageAttachmentFiles([], [text, drop(bytes('source'), 'source.js', 'application/javascript')], String, true);
  expect(staged.errors).toEqual([]);
  expect(staged.attachments.map((file) => file.name)).toEqual(['source.rs', 'source.js']);
});

it('keeps prompt labels, optimistic metadata and capability checks independent from attachment bodies', () => {
  const local = pending('private words');
  const folder = { ...pending('notes/', true), id: 'folder' };
  const image = { media_type: 'image/png' as const, data: 'AQID', name: 'sample.png', size: 3, id: 'image', previewUrl: '' };
  const linked = [{ ...folder, mentions: [{ start: 0, label: 'docs' }] }, {
    ...image, mentions: [{ start: 6, label: 'sample.png' }],
  }, local];
  expect(attachmentChoices(linked).map(({ label }) => label)).toEqual(['docs', 'sample.png', 'report.txt']);
  const prompt = '@docs @sample.png';
  expect(attachmentPrompt(prompt, linked)).toBe('@docs [local context 1 of 2, folder listing] @sample.png [attachment 1 of 1, image]');
  expect(attachmentPrompt(prompt, linked, 'Expanded')).toContain('Expanded\n\nAttachment references\n@docs [local context');
  expect(attachmentPrompt(prompt, linked, 'Expanded')).not.toContain(local.data);
  const inputs = attachmentInputs(linked);
  expect(inputs.map((row) => row.media_type)).toEqual(['text/x-directory-list', 'image/png', 'text/plain']);
  expect(inputs.every((row) => Object.keys(row).sort().join() === 'data,media_type,name')).toBe(true);
  const optimistic = requestAttachments(inputs, true);
  expect(optimistic.attachments).toEqual([{ kind: 'folder', name: folder.name }, inputs[1], { kind: 'text', name: local.name }]);
  expect(JSON.stringify(optimistic)).not.toContain(local.data);
  expect(JSON.stringify(optimistic)).not.toContain(folder.data);
  expect(requestAttachments([local, folder])).toEqual({});
  expect(stagedMedia(linked)).toEqual({ images: ['image/png'], encodedBytes: 4, documents: 0, context: 2 });
  const staged = stagedMedia([local, folder]);
  expect(mediaConflict({ images: [], pdf: 'unsupported' }, staged)).toBeNull();
  const board = { activeSession: null, agents: [], models: [], modelId: 'plain', draftModelId: undefined, turns: [] };
  expect(reviewMedia(board, staged).blocked).toBeNull();
  expect(reviewMedia(board, staged, { subtask: true, agent: null, model: null }).blocked).toContain('Subtask');
});

it('never recovers files to another incarnation of a chat or retains excess local context', () => {
  const input = { board: { workspacePath: '/workspace', activeSessionId: 'chat', activeSession: { created_at: 1 } },
    attachmentRead: null, composerOwner: 1, composerRevision: 1, quotes: [], draft: '', pendingAttachments: [pending('text')] };
  const failed = rejectedDraft(input);
  const changed = { ...input, board: { ...input.board, activeSession: { created_at: 2 } } };
  expect(keepRejectedDraft(failed)).toBe(true);
  expect(sameSubmission(input, changed)).toBe(false);
  expect(ownsRejectedDraft(changed, failed)).toBe(false);
  expect(keepRejectedDraft({ ...failed, pendingAttachments: [pending('x'.repeat(MAX_CONTEXT_BYTES)), pending('a')] })).toBe(false);
});

it('splits large previews without dropping text or breaking CRLF or surrogate pairs', () => {
  const data = 'x'.repeat(16383) + '🙂' + 'z'.repeat(16383) + '\r\n' + 'last';
  const offsets = contextPageOffsets(data);
  expect(offsets).toEqual([0, 16385, 32770]);
  expect(offsets.map((start, i) => data.slice(start, offsets[i + 1])).join('')).toBe(data);
});
