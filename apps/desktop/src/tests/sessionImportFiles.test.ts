import { beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import {
  cancelOpenCodeImport, confirmOpenCodeImport, importSessionFile, reviewOpenCodeImport,
} from '../contract';
import { checkedSessionImport, importTicket, matchesSessionImport } from '../lib/sessionImport';
import { SESSION_ID, SESSION_ID_2, session, snapshot } from './fixtures';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const ticket = 'a4dbd541-a00d-4d9d-accc-1c0c32100019';
const owner = { workspacePath: 'C:/project', sessionId: SESSION_ID };
const review = { ticket, messages: 3, images: 2, documents: 1, attachmentBytes: 1234 };
const row = session({ id: SESSION_ID_2 });
const result = snapshot({ workspace_path: owner.workspacePath, session: row, sessions: [row, session()] });

beforeEach(() => { vi.mocked(invoke).mockReset(); });

it('submits only the project, chat and opaque ticket to the native file review, commit and dismissal', async () => {
  vi.mocked(invoke).mockResolvedValueOnce(null).mockResolvedValueOnce(review)
    .mockResolvedValueOnce(result).mockResolvedValueOnce(undefined);
  const draft = { ...owner, sessionId: null };
  expect(await reviewOpenCodeImport(draft)).toBeNull();
  expect(await reviewOpenCodeImport(owner)).toBe(review);
  expect(await confirmOpenCodeImport(owner, ticket)).toBe(result);
  await cancelOpenCodeImport(ticket);
  expect(vi.mocked(invoke).mock.calls).toEqual([
    ['review_opencode_import', { owner: draft }],
    ['review_opencode_import', { owner }],
    ['confirm_opencode_import', { owner, ticket }],
    ['cancel_opencode_import', { ticket }],
  ]);
});

it('reviews recordings in exact aggregate counts and retains legacy receipts', () => {
  const audio = { ...review, images: 0, documents: 0, recordings: 2, attachmentBytes: 100 };
  expect(checkedSessionImport(audio)).toEqual(audio);
  expect(checkedSessionImport({ ...review, recordings: 0 })).toEqual(review);
  for (const recordings of [101, undefined, null, -1, 1.2, '2', NaN, Infinity]) {
    expect(checkedSessionImport({ ...audio, recordings })).toBeUndefined();
  }
  expect(checkedSessionImport({ ...audio, sha256: 'private' })).toBeUndefined();
});

it('binds native JSON and OpenCode text-only imports without setting an embedded file flag', async () => {
  const path = 'C:\\exports\\chat.json';
  await importSessionFile(path, false, owner);
  await importSessionFile(path, true, owner);
  expect(vi.mocked(invoke).mock.calls).toEqual([
    ['import_session_file', { owner, path }],
    ['import_session_file', { owner, path, fromOpencode: true }],
  ]);
});

it('accepts exact totals including text-only receipts and rejects ambiguous or extraneous data', () => {
  const empty = { ...review, images: 0, documents: 0, attachmentBytes: 0 };
  expect(checkedSessionImport(review)).toEqual(review);
  expect(checkedSessionImport(empty)).toEqual(empty);
  for (const value of [
    undefined, null, [], {}, { ...review, messages: 0 }, { ...review, title: 'Untrusted' },
    { ...review, path: '/local/file.json' }, { ...review, attachmentBytes: 0 },
    { ...review, attachmentBytes: 1 }, { ...empty, attachmentBytes: 1 },
    ...['messages', 'images', 'documents', 'attachmentBytes'].flatMap((name) =>
      [undefined, null, false, '1', -1, 0.2, NaN, Infinity, 2 ** 53].map((number) => ({ ...review, [name]: number }))),
  ]) expect(checkedSessionImport(value)).toBeUndefined();
  for (const bad of [12, false, {}, null, undefined, 'arbitrary', ticket + ' ', '00000000-0000-0000-0000-000000000000']) {
    expect(importTicket({ ...review, ticket: bad })).toBeUndefined();
    expect(checkedSessionImport({ ...review, ticket: bad })).toBeUndefined();
  }
  expect(importTicket({ ...review, messages: -1 })).toBe(ticket);
});

it('only opens a fresh primary chat with the matching project and creation identity in the reply', () => {
  expect(matchesSessionImport(result, owner)).toBe(true);
  expect(matchesSessionImport(result, { ...owner, sessionId: row.id })).toBe(false);
  for (const patch of [
    { workspace_path: 'C:/other' }, { session: null }, { session: { ...row, parent_id: SESSION_ID } },
    { sessions: [] }, { sessions: [{ ...row, created_at: row.created_at + 1 }] },
    { sessions: [{ ...row, parent_id: SESSION_ID }] },
  ]) expect(matchesSessionImport({ ...result, ...patch }, owner)).toBe(false);
});
