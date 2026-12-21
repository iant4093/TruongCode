import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PendingReply, type ReplyProgress } from '../lib/pendingReply';
import { checkedQuestionQueue } from '../lib/questions';

function delay<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}

const request = { id: 'reply-a' };
const next = { id: 'reply-b' };

describe('Pending reply delivery', () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => {
    expect(vi.getTimerCount()).toBe(0);
    vi.useRealTimers();
  });

  it('claims synchronously and ignores a reentrant send before the first IPC returns', async () => {
    const sender = new PendingReply(15_000, vi.fn());
    const again = vi.fn(async () => true);
    const attempt = sender.submit(request, async () => {
      expect(await sender.submit(request, again, again)).toBe('discarded');
      return true;
    }, again);
    expect(await attempt).toBe('accepted');
    expect(again).not.toHaveBeenCalled();
  });

  it('waits for a fresh read after failure and ignores probes from a previous attempt', async () => {
    let progress: ReplyProgress<typeof request> | null = null;
    const sender = new PendingReply<typeof request>(15_000, (status) => { progress = status; });
    const write = delay<boolean>();
    const before = delay<boolean>();
    const after = delay<boolean>();
    const check = vi.fn().mockReturnValueOnce(before.promise).mockReturnValueOnce(after.promise);
    const first = sender.submit(request, () => write.promise, check);
    await vi.advanceTimersByTimeAsync(15_000);
    expect(check).toHaveBeenCalledTimes(1);
    write.resolve(false);
    await vi.advanceTimersByTimeAsync(0);
    expect(check).toHaveBeenCalledTimes(2);
    after.resolve(true);
    expect(await first).toBe('retry');
    const retry = delay<boolean>();
    const action = sender.submit(request, () => retry.promise, check);
    before.resolve(false);
    await vi.advanceTimersByTimeAsync(0);
    expect(progress).toMatchObject({ request, phase: 'sending' });
    retry.resolve(true);
    expect(await action).toBe('accepted');
    expect(progress).toBeNull();
  });

  it('rejects delayed grants when a suspended webview has not fired its timer', async () => {
    const sender = new PendingReply(15_000, vi.fn());
    const write = delay<boolean>();
    const result = sender.submit(request, () => write.promise, vi.fn());
    vi.setSystemTime(Date.now() + 16_000);
    write.resolve(true);
    expect(await result).toBe('late');
  });

  it('times out the status read without retrying a write or treating silence as absence', async () => {
    const report = vi.fn();
    const sender = new PendingReply(30_000, report);
    const send = vi.fn(async () => false);
    const delayed = delay<boolean>();
    const check = vi.fn().mockReturnValueOnce(delayed.promise).mockResolvedValueOnce(false);
    const result = sender.submit(request, send, check);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(report).toHaveBeenLastCalledWith(expect.objectContaining({ phase: 'unknown' }));
    delayed.resolve(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(await sender.submit(request, send, check)).toBe('discarded');
    const state = report.mock.calls.at(-1)![0] as ReplyProgress<typeof request>;
    state.check();
    state.check();
    expect(await result).toBe('absent');
    expect(send).toHaveBeenCalledTimes(1);
    expect(check).toHaveBeenCalledTimes(2);
  });

  it('clears retired attempts after the deadline and fences replies from both prior owners and unmounted queues', async () => {
    const report = vi.fn();
    const sender = new PendingReply(15_000, report);
    const write = delay<boolean>();
    const check = vi.fn(async () => true);
    const first = sender.submit(request, () => write.promise, check);
    sender.retire(request.id);
    await vi.advanceTimersByTimeAsync(15_000);
    expect(await first).toBe('discarded');
    expect(await sender.submit(request, check, check)).toBe('discarded');
    const second = sender.submit(next, () => write.promise, check);
    const third = sender.submit({ id: 'reply-c' }, () => write.promise, check);
    expect(await second).toBe('discarded');
    sender.clear();
    expect(await third).toBe('discarded');
    write.resolve(true);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(check).not.toHaveBeenCalled();
    expect(report).toHaveBeenLastCalledWith(null);
  });
});

const pending = { id: 'question', session_id: 'owner', created_at: 123, call_id: 'call',
  questions: [{ question: 'Proceed?', options: [{ label: 'Yes' }], multiple: false, custom: false }] };

it('preserves exact pending question identities and rejects malformed or changed receipts', () => {
  expect(checkedQuestionQueue([structuredClone(pending)], [pending])?.[0]).toBe(pending);
  expect(checkedQuestionQueue([], [pending])).toEqual([]);
  for (const malformed of [null, [{}], [pending, pending], [pending, null], [{ ...pending, session_id: 'other' }],
    [{ ...pending, call_id: 'next' }], [{ ...pending, created_at: 0 }],
    [{ ...pending, questions: [{ question: 'Other?', options: [] }] }]]) {
    expect(checkedQuestionQueue(malformed, [pending])).toBeUndefined();
  }
});
