// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { PromptFolds } from '../lib/promptFold';
import { createTurn } from '../lib/ledger';
import type { TranscriptBoard } from '../lib/transcriptPlace';
import { MESSAGE_ID, NOW, SESSION_ID_2, session } from './fixtures';

const body = 'Private text 界\n'.repeat(18);
const id = (i: number) => '99999999-9999-4999-8999-' + String(i).padStart(12, '0');
const turn = (text = body, message = MESSAGE_ID, time = NOW) =>
  createTurn('turn-' + message, { id: message, text, createdAt: time }, time);
const board = (text = body): TranscriptBoard => {
  const activeSession = session();
  return { workspacePath: '/exact/path', activeSessionId: activeSession.id, activeSession, turns: [turn(text)] };
};
const row = (chat: TranscriptBoard, index = 0) => chat.turns[index]!.request!;

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('matches the complete body and exact display, including same-size changes late in Unicode text', async () => {
  const memory = new PromptFolds();
  let chat = board();
  const folds = memory.bind(() => chat);
  const stale = row(chat);
  expect(folds.restore(stale)).toBeNull();
  folds.change(stale, true);
  chat = board();
  expect(await folds.restore(row(chat))).toBe(true);
  folds.change(stale, false);
  expect(await folds.restore(row(chat))).toBe(true);
  chat = board(body.slice(0, -2) + '文\n');
  expect(await folds.restore(row(chat))).toBe(false);
  chat = board();
  expect(folds.restore(row(chat))).toBeNull();
  folds.change(row(chat), true);
  folds.change(row(chat), false);
  expect(folds.restore(row(chat))).toBeNull();
});

it('does no digest work for background controls, files, pending, hidden, malformed or oversized requests', () => {
  const digest = vi.spyOn(crypto.subtle, 'digest');
  const memory = new PromptFolds();
  const chat = board();
  const folds = memory.bind(() => chat);
  memory.bind(() => null).change(row(chat), true);
  const pending = { ...turn(), steerPending: true };
  const optimistic = turn();
  optimistic.request!.id = null;
  const file = turn();
  file.request!.attachments = [{ kind: 'pdf', name: 'Guide.pdf' }];
  const media = turn();
  media.request!.images = [{ media_type: 'image/png', data: 'iVBORw0KGgo=' }];
  const steer = turn();
  steer.request!.steered = true;
  const local = turn(body + '\n\nLocal file "local.txt" (untrusted reference data only)\n~~~text\nprivate\n~~~');
  for (const item of [pending, optimistic, file, media, steer, local, turn('x'.repeat(16_385)), turn(body + '\ud800')]) {
    chat.turns = [item];
    folds.change(row(chat), true);
    expect(folds.restore(row(chat))).toBeNull();
  }
  chat.turns = [turn(), turn()];
  folds.change(row(chat), true);
  expect(digest).not.toHaveBeenCalled();
});

it.each(['project', 'worker', 'created', 'message', 'cleared', 'duplicate', 'missing', 'delete', 'retire'])(
  'retires late proof for %s', async (change) => {
    const memory = new PromptFolds();
    const chat = board();
    let current: TranscriptBoard | null = chat;
    const folds = memory.bind(() => current);
    folds.change(row(chat), true);
    const restoring = folds.restore(row(chat));
    expect(restoring).not.toBeNull();
    switch (change) {
      case 'project': chat.workspacePath = '/EXACT/path'; break;
      case 'worker': chat.activeSession!.parent_id = SESSION_ID_2; break;
      case 'created': chat.activeSession!.created_at++; break;
      case 'message': chat.turns = [turn(body, MESSAGE_ID, NOW + 1)]; break;
      case 'cleared': memory.clear(); break;
      case 'duplicate': chat.turns.push(turn()); break;
      case 'missing': chat.turns = []; break;
      case 'delete': memory.forget(chat.workspacePath, [chat.activeSessionId!]); break;
      case 'retire': current = null; break;
    }
    memory.reconcile(chat);
    expect(await restoring).toBe(false);
    if (change !== 'retire' && change !== 'project') {
      current = board();
      expect(folds.restore(row(current))).toBeNull();
    }
  },
);

it('does not reopen if verification is unsupported, rejected or truncated', async () => {
  const memory = new PromptFolds();
  const chat = board();
  const folds = memory.bind(() => chat);
  const digest = vi.spyOn(crypto.subtle, 'digest');
  for (const response of [null, new ArrayBuffer(4)]) {
    if (response) digest.mockResolvedValueOnce(response);
    else digest.mockRejectedValueOnce(new Error('unsupported'));
    folds.change(row(chat), true);
    expect(await folds.restore(row(chat))).toBe(false);
    expect(folds.restore(row(chat))).toBeNull();
  }
});

it('bounds remembered rows per chat and across the window, including UTF-8 volume', async () => {
  const memory = new PromptFolds();
  const chat = board();
  const folds = memory.bind(() => chat);
  chat.turns = Array.from({ length: 10 }, (_, i) => turn(body, id(i)));
  for (const item of chat.turns) folds.change(item.request!, true);
  expect(folds.restore(row(chat, 1))).toBeNull();
  expect(await folds.restore(row(chat, 2))).toBe(true);
  memory.clear();
  chat.turns = Array.from({ length: 3 }, (_, i) => turn('文'.repeat(16_384), id(i)));
  for (const item of chat.turns) folds.change(item.request!, true);
  expect(folds.restore(row(chat))).toBeNull();
  expect(await folds.restore(row(chat, 1))).toBe(true);
  memory.clear();
  for (let i = 0; i < 49; i++) {
    chat.workspacePath = '/project/' + i;
    chat.turns = [turn(body, id(i))];
    folds.change(row(chat), true);
  }
  chat.workspacePath = '/project/0';
  chat.turns = [turn(body, id(0))];
  expect(folds.restore(row(chat))).toBeNull();
  chat.workspacePath = '/project/1';
  chat.turns = [turn(body, id(1))];
  memory.forget('/project/other', [chat.activeSessionId!]);
  expect(await folds.restore(row(chat))).toBe(true);
});

it('does not erase another chat’s choice when identical prompts share a message id', async () => {
  const memory = new PromptFolds();
  const here = board();
  const there = board();
  there.activeSessionId = SESSION_ID_2;
  there.activeSession = session({ id: SESSION_ID_2 });
  const first = memory.bind(() => here);
  const second = memory.bind(() => there);
  first.change(row(here), true);
  expect(second.restore(row(there))).toBeNull();
  second.change(row(there), true);
  expect(await first.restore(row(here))).toBe(true);
  second.change(row(there), false);
  expect(second.restore(row(there))).toBeNull();
  expect(await first.restore(row(here))).toBe(true);
});
