import { expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { sendQueuedFiles } from '../contract';
import {
  eligibleFileTray, fileQueueAccepted, fileQueueRequest, finishFileTurn,
  keepFileQueue, queueFiles, type FileQueueOwner,
} from '../lib/queuedFiles';
import { activeSteer } from '../lib/steering';
import { stateFromSnapshot } from '../lib/workbench';
import { SESSION_ID, SESSION_ID_2, session, snapshot, userMessage } from './fixtures';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const run = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const next = 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb';
const active = (id = run) => stateFromSnapshot(snapshot({
  busy: true, steer_turn_id: id, running_session_ids: [SESSION_ID],
  running_session_id: SESSION_ID, messages: [userMessage('first', 'First request')],
}));
const idle = () => stateFromSnapshot(snapshot({ busy: false, steer_turn_id: null }));
const file = { id: 'document', name: 'doc.pdf', media_type: 'application/pdf' as const,
  data: 'JVBERi0=', size: 5, mentions: [{ start: 0, label: 'doc.pdf' }] };
const held = {
  draft: '@doc.pdf please', pendingAttachments: [file], quotes: [], composerOwner: 1, sequence: 4,
  workspacePath: '/work/demo', activeSessionId: SESSION_ID, sessionCreatedAt: session().created_at,
  heldForReview: true as const,
};
const owner: FileQueueOwner = {
  board: active(), composerOwner: 1, preferences: { activeTabId: 'current' }, rejected: [held],
};
const route = activeSteer(owner.board)!;
const waiting = queueFiles(owner, held, route)!;
const ready = finishFileTurn(owner, waiting, SESSION_ID, true)!;
const settled = { ...owner, board: idle() };

it('binds an explicit file follow-up to the exact held row and running root', () => {
  expect(waiting?.phase).toBe('waiting');
  expect(queueFiles(owner, { ...held }, route)).toBeUndefined();
  const ordinary = { ...held, heldForReview: undefined };
  expect(queueFiles({ ...owner, rejected: [ordinary] }, ordinary, route)).toBeUndefined();
  expect(queueFiles(settled, held, route)).toBeUndefined();
  expect(queueFiles(owner, held, { ...route, turn: { ...route.turn, turn_id: next } })).toBeUndefined();
  expect(fileQueueRequest(owner, waiting)).toBeUndefined();
  expect(fileQueueRequest(settled, waiting)).toBeUndefined();
  expect(finishFileTurn(owner, waiting, SESSION_ID_2, true)).toBe(waiting);
  expect(finishFileTurn(owner, waiting, SESSION_ID, false)).toBeUndefined();
  expect(finishFileTurn({ ...owner, board: active(next) }, waiting, SESSION_ID, true)).toBeUndefined();
  expect(ready?.phase).toBe('ready');
  expect(fileQueueRequest(owner, ready)).toBeUndefined();
  expect(finishFileTurn(owner, ready, SESSION_ID, true)).toBeUndefined();
});

it('leaves the tray for manual review when its window, root, agent or route changes', () => {
  const { board } = settled;
  for (const stale of [
    { ...settled, preferences: { activeTabId: 'other' } },
    { ...settled, composerOwner: 2 },
    { ...settled, rejected: [{ ...held }] },
    ...[active(next), { ...board, activeSessionId: SESSION_ID_2 }, { ...board, workspacePath: '/other' },
      { ...board, activeSession: session({ created_at: session().created_at + 1 }) },
      { ...board, activeSession: session({ parent_id: SESSION_ID_2 }) },
      { ...board, cancelling: true }, { ...board, runningSessionIds: [SESSION_ID] },
      { ...board, modelId: 'other' }, { ...board, agent: 'reviewer' }, { ...board, mode: 'plan' as const },
    ].map(board => ({ ...settled, board })),
  ]) {
    expect(keepFileQueue(stale, ready)).toBe(false);
    expect(fileQueueRequest(stale, ready)).toBeUndefined();
  }
});

it('never interprets a held command, quote, unsupported file or charge warning as implicit consent', () => {
  for (const draft of ['/side status', '  /tool:fetch', '\t!echo test', '/setup', '/task', '/goal']) {
    expect(eligibleFileTray(owner.board, { ...held, draft })).toBe(false);
  }
  expect(eligibleFileTray(owner.board, { ...held, pendingAttachments: [] })).toBe(false);
  expect(eligibleFileTray(owner.board, { ...held, quotes: [{
    id: 'quote', text: 'quote', role: 'file', turnId: '', messageId: null,
  }] })).toBe(false);
  for (const pdf of ['unsupported', 'gateway'] as const) {
    const board = { ...settled.board, models: settled.board.models.map(model => ({
      ...model, input_media: { ...model.input_media, pdf },
    })) };
    expect(fileQueueRequest({ ...settled, board }, ready)).toBeUndefined();
  }
});

it('sends one explicit typed request with exact inline bytes and no picker or queue metadata', async () => {
  const request = fileQueueRequest(settled, ready)!;
  expect(request).toEqual({
    session_id: SESSION_ID, workspace_path: held.workspacePath, created_at: held.sessionCreatedAt,
    agent: route.agent, model: route.model, mode: route.mode, turn_id: run,
    prompt: expect.stringContaining('[attachment 1 of 1, PDF]'),
    attachments: [{ name: 'doc.pdf', media_type: 'application/pdf', data: file.data }],
  });
  const result = { session_id: SESSION_ID, turn_id: next };
  vi.mocked(invoke).mockResolvedValueOnce(result);
  expect(await sendQueuedFiles(request)).toEqual(result);
  expect(invoke).toHaveBeenCalledExactlyOnceWith('send_queued_files', { request });
  const sending = { ...ready, phase: 'sending' as const };
  expect(fileQueueAccepted(ready, result)).toBe(false);
  expect(fileQueueAccepted(sending, result)).toBe(true);
  expect(fileQueueRequest(settled, sending)).toBeUndefined();
  for (const change of [{ turn_id: undefined }, { turn_id: 'bad' }, { turn_id: run },
    { created_workspace: held.workspacePath }, { created_session_at: held.sessionCreatedAt },
    { session_id: SESSION_ID_2 }]) {
    expect(fileQueueAccepted(sending, { ...result, ...change })).toBe(false);
  }
});

it('allows a files-only row without reconstructing reference marks from its name', () => {
  const row = { ...held, draft: '', pendingAttachments: [{ ...file, mentions: undefined }] };
  const source = { ...owner, rejected: [row] };
  const item = queueFiles(source, row, route);
  const done = finishFileTurn(source, item, SESSION_ID, true)!;
  const request = fileQueueRequest({ ...source, board: idle() }, done);
  expect(request?.prompt).toBe('');
  expect(request?.attachments).toHaveLength(1);
});
