import { expect, it } from 'vitest';
import type { MessageDto, MessagePart } from '../contract';
import { buildTurnsFromMessages } from '../lib/ledger';
import { filterPrompts, promptRows } from '../lib/messageNav';
import { attachmentPrompts, currentAttachmentPrompt } from '../lib/messageNavMedia';
import { SESSION_ID_2, assistantMessage, session, textPart, userMessage } from './fixtures';

const chat = session();
const root = '/work/demo';
const image = (name?: string): MessagePart => ({ type: 'image', media_type: 'image/png', name, data: 'iVBORw0KGgo=' });
const document: MessagePart = { type: 'document', media_type: 'application/pdf', name: 'Guide.pdf',
  data: btoa('%PDF-1.4\n%%EOF') };
const audio: MessagePart = { type: 'recording', media_type: 'audio/wav', name: 'Notes.wav', size: 920, sha256: '1'.repeat(64) };
const video: MessagePart = { type: 'recording', media_type: 'video/mp4', name: 'Video.mp4', size: 800, sha256: '3'.repeat(64) };
const saved = (id: string, ...parts: MessagePart[]): MessageDto => ({ ...userMessage(id, ''), parts });

it('searches every attachment in display order without copying bodies, data or digests', () => {
  const turns = buildTurnsFromMessages([
    userMessage('plain', 'Not an attachment.jpg'),
    saved('mixed', textPart('A private question'), image('資料 圖.png'), audio, document, video, image('second.png')),
    saved('images', image('One.png'), image('Two.png')),
  ]);
  const original = promptRows(turns);
  for (const file of turns[1].request!.attachments!) {
    if (!('kind' in file)) Object.defineProperty(file, 'data', { get() { throw Error('read image payload'); } });
  }
  const media = attachmentPrompts(turns, chat, root);
  expect(media.map(row => [row.number, row.count, row.label])).toEqual([
    [2, 5, 'Image 資料 圖.png · Audio Notes.wav · PDF Guide.pdf · Video Video.mp4 · Image second.png'],
    [3, 2, 'Image One.png · Image Two.png'],
  ]);
  for (const query of ['資料 圖.png', 'notes.WAV', 'pdf', 'video', 'SECOND.PNG', '#2']) {
    expect(filterPrompts(media, query)).toEqual([media[0]]);
  }
  expect(filterPrompts(media, 'two.png')).toEqual([media[1]]);
  expect(JSON.stringify(media)).not.toMatch(/private|jpg|1111111111|iVBOR|%PDF|\/work/);
  expect(promptRows(turns)).toEqual(original);
  expect(filterPrompts(original, 'second.png')).toEqual([]);
  expect(filterPrompts(original, 'private')).toEqual([original[1]]);
});

it('requires the same saved request, session, prompt number, names and timestamp', () => {
  const message = saved('one', image('One.png'));
  const turns = buildTurnsFromMessages([message]);
  const row = attachmentPrompts(turns, chat, root)[0];
  expect(currentAttachmentPrompt(row, turns, chat, root)).toBe(true);
  expect(currentAttachmentPrompt(row, turns, session({ parent_id: SESSION_ID_2 }), root)).toBe(false);
  expect(currentAttachmentPrompt(row, turns, session({ id: SESSION_ID_2 }), root)).toBe(false);
  expect(currentAttachmentPrompt({ ...row, createdAt: 0 }, turns, chat, root)).toBe(false);
  expect(currentAttachmentPrompt({ ...row, number: 2 }, turns, chat, root)).toBe(false);
  expect(currentAttachmentPrompt({ ...row, count: 2 }, turns, chat, root)).toBe(false);
  expect(attachmentPrompts(turns, session({ id: SESSION_ID_2 }), root)).toEqual([]);
  expect(attachmentPrompts(turns, session({ parent_id: SESSION_ID_2 }), root)).toEqual([]);
  expect(attachmentPrompts(turns, chat, '')).toEqual([]);
  expect(attachmentPrompts(buildTurnsFromMessages([message, message]), chat, root)).toEqual([]);
  const turn = turns[0];
  expect(attachmentPrompts([{ ...turn, request: { ...turn.request! } }], chat, root)).toEqual([]);
  expect(attachmentPrompts([{ ...turn, steerPending: true }], chat, root)).toEqual([]);
  expect(attachmentPrompts([{ ...turn, blocks: [] }], chat, root)).toEqual([]);
  const unnamed = buildTurnsFromMessages([saved('unnamed', image())]);
  expect(attachmentPrompts(unnamed, chat, root)[0].label).toBe('Attached image');
  unnamed[0].request!.images![0].media_type = 'image/svg+xml';
  expect(attachmentPrompts(unnamed, chat, root)).toEqual([]);
  turn.request!.images![0].name = 'Replaced.png';
  expect(currentAttachmentPrompt(row, turns, chat, root)).toBe(false);
});

it('omits private, unsafe, generated and ambiguous inputs, even in mixed lists', () => {
  for (const name of ['/home/user/key.png', 'C:\\private\\x.png', '../foo.png', 'x\u2028y.png', '.env',
    'https://test.example', 'data:image/png', 'tokens%2fpath.png', 'blob:private', 'id_rsa', 'key\u2066.png',
    'evil\u200b.png', '\ud800.png', 'credentials.json', '<tag>.png', 'x'.repeat(201)]) {
    expect(attachmentPrompts(buildTurnsFromMessages([saved('bad', image(name))]), chat, root)).toEqual([]);
  }
  const turns = buildTurnsFromMessages([
    assistantMessage('response', [image('assistant.png')]),
    saved('valid', image('credentials.json'), image('Public.png')),
    saved('excessive', ...Array.from({ length: 9 }, () => image('Too many.png'))),
  ]);
  expect(attachmentPrompts(turns, chat, root).map(row => [row.count, row.label])).toEqual([[1, 'Image Public.png']]);
});
