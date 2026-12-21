import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { SessionJobRow } from '../contract';
import {
  canStopJob, checkJobCopy, chooseJobAction, jobStatus, reconcileJobCopy, requestJobSnapshot,
  sameJobsOwner, sessionJobsOwner,
  type SessionJobsReview,
} from '../lib/sessionJobs';
import { session } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const chat = session();
const board = { activeSession: chat, activeSessionId: chat.id, agent: 'build', mode: 'build' as const,
  workspacePath: 'C:/work/demo' };
const owner = sessionJobsOwner(board, 'first', 4)!;
const row: SessionJobRow = { id: 'sh_4cd31adf', notification_id: '11111111-1111-4111-8111-111111111111',
  status: 'running', elapsed_ms: 1400, stopping: false };
const listed: SessionJobsReview = { owner, rows: [row] };
const list = chooseJobAction(listed, { type: 'list' })!;
const read = chooseJobAction(listed, { type: 'read', row })!;
const reviewed = { ...listed, output: { job: row, lines: ['result'], clipped: false } };
const confirming = chooseJobAction(reviewed, { type: 'confirm', row })!;
const stopping = chooseJobAction(confirming, { type: 'stop', row })!;

beforeEach(() => { invoke.mockReset(); });

describe('Background jobs', () => {
  it('requires a primary Build chat and the exact tab, project, lifetime and chat creation time', () => {
    expect(sameJobsOwner(owner, sessionJobsOwner({ ...board }, 'first', 4))).toBe(true);
    for (const replacement of [{ activeSession: null }, { activeSessionId: 'other' }, { agent: 'custom' },
      { mode: 'plan' as const }, { mode: 'explore' as const }, { activeSession: session({ mode: 'plan' }) },
      { activeSession: session({ parent_id: 'parent' }) }, { workspacePath: '../sibling' }]) {
      expect(sessionJobsOwner({ ...board, ...replacement }, 'first', 4)).toBeNull();
    }
    for (const replacement of [{ sessionId: 'changed' }, { tab: 'duplicate' }, { createdAt: 0 },
      { workspace: '/work/other' }, { generation: 5 }]) {
      expect(sameJobsOwner(owner, { ...owner, ...replacement })).toBe(false);
    }
  });

  it('requires separate review and confirmation of the exact running instance', () => {
    const stop = { type: 'stop', row } as const;
    for (const invalid of [listed, list, read, reviewed, stopping, { ...confirming, output: undefined },
      { ...confirming, confirming: { ...row } }, { ...confirming, rows: [{ ...row }] }]) {
      expect(chooseJobAction(invalid, stop)).toBeNull();
    }
    expect(chooseJobAction(confirming, { ...stop, row: { ...row } })).toBeNull();
    expect(chooseJobAction(confirming, { type: 'cancel' })).toEqual(reviewed);
    expect(chooseJobAction(confirming, stop)?.pending).toEqual(stop);
    expect(chooseJobAction(read, { type: 'list' })).toEqual(list);
    expect(chooseJobAction(reviewed, { type: 'list' })).toEqual(list);
    expect(chooseJobAction(confirmedAs('killed'), stop)).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
  });

  it('distinguishes running, stopping and terminal statuses', () => {
    expect(jobStatus(row)).toBe('Running');
    expect(canStopJob(row)).toBe(true);
    expect(jobStatus({ ...row, stopping: true })).toBe('Stopping');
    expect(canStopJob({ ...row, stopping: true })).toBe(false);
    for (const [status, label] of [
      ['killed', 'Stopped'], ['timed_out', 'Timed out'], ['exited', 'Exited'],
    ] as const) {
      const finished = { ...row, status };
      expect(jobStatus(finished)).toBe(label);
      expect(canStopJob(finished)).toBe(false);
      const final = confirmedAs(status);
      expect(chooseJobAction(final, { type: 'stop', row: final.confirming })).toBeNull();
    }
  });

  it('binds each IPC to the reviewed identity and projects only safe row fields', async () => {
    const target = { sessionId: owner.sessionId, workspace: owner.workspace };
    const identity = { ...target, id: row.id, notificationId: row.notification_id };
    invoke.mockResolvedValueOnce([{ ...row, command: 'private' }])
      .mockResolvedValueOnce({ ...reviewed.output, logPath: 'private' })
      .mockResolvedValueOnce({ ...row, stopping: true });
    expect(await requestJobSnapshot(list)).toEqual(listed);
    expect(await requestJobSnapshot(read)).toEqual(reviewed);
    expect(await requestJobSnapshot(stopping)).toMatchObject({ rows: [{ stopping: true }] });
    expect(invoke.mock.calls).toEqual([
      ['list_session_jobs', target], ['read_session_job', identity], ['stop_session_job', identity],
    ]);
  });

  it('fails closed on ambiguous or malformed lists', async () => {
    const duplicateId = { ...row, notification_id: '22222222-2222-4222-8222-222222222222' };
    const duplicateReceipt = { ...row, id: 'sh_aabbccdd' };
    for (const payload of [null, {}, [null], [{ ...row, id: 'private' }], [{ ...row, notification_id: 'private' }],
      [{ ...row, status: 'private' }], [{ ...row, stopping: 0 }], [{ ...row, elapsed_ms: -1 }],
      [row, duplicateId], [row, duplicateReceipt], Array.from({ length: 33 }, () => row)]) {
      invoke.mockResolvedValueOnce(payload);
      expect(await requestJobSnapshot(list)).toEqual({ owner, rows: [], error: expect.any(String) });
    }
  });

  it('never displays output for a different instance or unsafe, oversized text', async () => {
    for (const changes of [{ job: { ...row, id: 'sh_4cd31adb' } },
      { job: { ...row, notification_id: '22222222-2222-4222-8222-222222222222' } },
      { lines: Array(2) }, { lines: ['\ud800'] }, { lines: ['\udfff'] }, { lines: [42] }, { lines: ['a\nb'] }, { lines: ['\u202eprivate'] }, { lines: ['\u001b[31mprivate'] },
      { lines: ['🔒'.repeat(4097)] }, { lines: Array(257).fill('a') }, { clipped: 'false' }]) {
      invoke.mockResolvedValueOnce({ ...reviewed.output, ...changes });
      expect(await requestJobSnapshot(read)).toEqual({ owner, rows: [], error: expect.any(String) });
    }
    invoke.mockResolvedValueOnce({ ...reviewed.output, lines: ['🔒'.repeat(4096)] });
    expect((await requestJobSnapshot(read)).output?.lines).toHaveLength(1);
  });

  it('requires the original review, a fresh check and a separate unexpired copy gesture', async () => {
    const start = { type: 'copy', row } as const;
    const finish = { type: 'copy-now', row } as const;
    for (const invalid of [listed, list, read, confirming, stopping, { ...reviewed, rows: [{ ...row }] },
      { ...reviewed, output: { ...reviewed.output, lines: [''] } }]) {
      expect(chooseJobAction(invalid, start)).toBeNull();
    }
    const checking = chooseJobAction(reviewed, start)!;
    expect(chooseJobAction(checking, { type: 'cancel' })).toEqual(reviewed);
    expect(chooseJobAction(checking, finish)).toBeNull();
    invoke.mockResolvedValueOnce({ ...reviewed.output, job: { ...row, elapsed_ms: 1401 } });
    const ready = await checkJobCopy(checking);
    expect(ready.output).toBe(reviewed.output);
    expect(ready.copy?.phase).toBe('ready');
    expect(invoke.mock.calls).toEqual([['read_session_job', {
      sessionId: owner.sessionId, workspace: owner.workspace, id: row.id, notificationId: row.notification_id,
    }]]);
    const writing = chooseJobAction(ready, finish)!;
    expect(writing.copy?.phase).toBe('writing');
    expect(chooseJobAction(writing, finish)).toBeNull();
    expect(chooseJobAction({ ...ready, copy: { phase: 'ready', expires: Date.now() - 1 } }, finish)).toBeNull();
    for (const state of [checking, ready, writing]) {
      expect(chooseJobAction(state, start)).toBeNull();
      expect(chooseJobAction(state, { type: 'confirm', row })).toBeNull();
      expect(chooseJobAction(state, { ...finish, row: { ...row } })).toBeNull();
    }
  });

  it('retains only the original immutable lines and rejects changed, ambiguous or invalid re-reads', async () => {
    const lines = ['é', '🔒', '', 'end '];
    invoke.mockResolvedValueOnce({ ...reviewed.output, lines });
    const snapshot = await requestJobSnapshot(read);
    expect(Object.isFrozen(snapshot.output?.lines)).toBe(true);
    const checking = chooseJobAction(snapshot, { type: 'copy', row: snapshot.output!.job })!;
    lines[0] = 'e\u0301';
    expect(snapshot.output?.lines[0]).toBe('é');
    for (const change of [{ lines }, { lines: ['é', '🔒', '', 'end'] }, { lines: ['é', '🔒', 'end '] },
      { lines: ['private'] }, { lines: ['a\nb'] }, { lines: ['\ud800'] }, { lines: Array(4) },
      { lines: ['🔒'.repeat(4097)] }, { clipped: true }, { job: { ...row, stopping: true } },
      { job: { ...row, status: 'exited' } }, { job: { ...row, id: 'sh_4cd31adb' } },
      { job: { ...row, notification_id: '22222222-2222-4222-8222-222222222222' } }]) {
      invoke.mockResolvedValueOnce({ ...snapshot.output, ...change });
      expect(await checkJobCopy(checking)).toEqual({ owner, rows: [], error: expect.stringContaining('Refresh') });
    }
    expect(invoke.mock.calls.every(([name]) => name === 'read_session_job')).toBe(true);
  });

  it('parks behind a single matching shell request and revokes on any competing permission', () => {
    const checking = chooseJobAction(reviewed, { type: 'copy', row })!;
    const request = { id: 'first', session_id: owner.sessionId, action: 'shell', target: 'bash_output ' + row.id } as const;
    const waiting = reconcileJobCopy(checking, [request]);
    expect(waiting.copy).toBe(checking.copy);
    expect(reconcileJobCopy(waiting, [request])).toBe(waiting);
    expect(reconcileJobCopy(waiting, [])).toBe(waiting);
    expect(reconcileJobCopy(waiting, [{ ...request, id: 'second' }]).copy).toBeUndefined();
    for (const prompts of [[{ ...request, session_id: 'other' }], [{ ...request, target: 'bash_output list' }],
      [{ ...request, action: 'read' as const }], [request, { ...request, id: 'also' }]]) {
      expect(reconcileJobCopy(checking, prompts).copy).toBeUndefined();
    }
  });

  it('never retries a failed stop or treats a mismatched response as success', async () => {
    const receipt = { ...row, notification_id: '22222222-2222-4222-8222-222222222222', stopping: true };
    invoke.mockRejectedValueOnce(new Error('private detail')).mockResolvedValueOnce(receipt).mockResolvedValueOnce(row);
    for (let index = 0; index < 3; index++) {
      const result = await requestJobSnapshot(stopping);
      expect(result).toEqual({ owner, rows: [], error: expect.stringContaining('Refresh') });
      expect(JSON.stringify(result)).not.toContain('private');
    }
    expect(invoke).toHaveBeenCalledTimes(3);
  });
});

function confirmedAs(status: SessionJobRow['status']) {
  const job = { ...row, status };
  return { owner, rows: [job], output: { job, lines: [], clipped: false }, confirming: job };
}
