// T74: quiet auto-accept — auto-accepted permission requests are answered
// allow-once with zero toasts, chimes or OS notifications. Only a failed
// auto-approval IPC call toasts (once per burst of overlapping requests).
import { describe, expect, it, vi } from 'vitest';
import type { PermissionAction, PermissionDecision } from '../contract';
import { permissionAutoApproved } from '../lib/accessMode';
import {
  AUTO_ACCEPT_ERROR_TOAST,
  createAutoAcceptController,
  type AutoAcceptRuntime,
} from '../lib/permissionAutoAccept';

function permission(id: string, action: PermissionAction = 'edit', target = 'src/lib.rs') {
  return { id, action, target };
}

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function harness(): {
  reply: ReturnType<typeof vi.fn>;
  toast: ReturnType<typeof vi.fn>;
  runtime: AutoAcceptRuntime;
} {
  const reply = vi.fn(async () => true);
  const toast = vi.fn();
  const runtime: AutoAcceptRuntime = { reply, toast };
  return { reply, toast, runtime };
}

describe('quiet auto-accept sender (T74)', () => {
  it('answers edit/shell/read allow-once with zero toasts under Accept all', async () => {
    const { reply, toast, runtime } = harness();
    const controller = createAutoAcceptController(runtime);
    const actions: readonly PermissionAction[] = ['edit', 'shell', 'read'];
    for (const [index, action] of actions.entries()) {
      expect(permissionAutoApproved('acceptAll', permission('current', action)), action).toBe(true);
      await expect(controller.accept(permission(`req-${index}`, action))).resolves.toBe(true);
    }
    expect(reply.mock.calls).toEqual([
      ['req-0', 'allow'],
      ['req-1', 'allow'],
      ['req-2', 'allow'],
    ]);
    // The T60 per-action `Auto-accepted <action> permission for <target>.`
    // info toast is gone: three auto-accepted actions produce no toast at all.
    expect(toast).not.toHaveBeenCalled();
    expect(controller.inFlight()).toBe(0);
  });

  it('Accept edits auto-accepts only edit silently; shell is not sent through the quiet sender', async () => {
    const { reply, toast, runtime } = harness();
    const controller = createAutoAcceptController(runtime);
    expect(permissionAutoApproved('acceptEdits', permission('current', 'edit'))).toBe(true);
    await controller.accept(permission('edit-only'));
    expect(reply).toHaveBeenCalledTimes(1);
    expect(reply).toHaveBeenCalledWith('edit-only', 'allow');
    expect(permissionAutoApproved('acceptEdits', permission('current', 'shell'))).toBe(false);
    expect(toast).not.toHaveBeenCalled();
  });

  it('never spends a classification grant via chat preferences or the quiet sender', async () => {
    const { reply, toast, runtime } = harness();
    const controller = createAutoAcceptController(runtime);
    for (const route of ['openai/gpt-6-luna', 'google/gemini-decision-1', 'google/gemini-decision-2']) {
      const request = permission(route, 'subagent', 'classify:' + route);
      for (const mode of ['acceptEdits', 'acceptAll', 'ask'] as const) {
        expect(permissionAutoApproved(mode, request)).toBe(false);
      }
      await expect(controller.accept(request)).resolves.toBe(false);
    }
    expect(controller.inFlight()).toBe(0);
    expect(reply).not.toHaveBeenCalled();
    expect(toast).not.toHaveBeenCalled();
    expect(permissionAutoApproved('acceptAll', permission('worker', 'subagent', 'explore'))).toBe(true);
  });

  it('skips one-time consent even in a mixed batch sent directly to Accept all', async () => {
    const { reply, toast, runtime } = harness();
    const controller = createAutoAcceptController(runtime);
    const requests = [
      permission('ordinary', 'read', 'history://search'),
      permission('earlier', 'read', 'history://earlier'),
      permission('calls', 'read', 'history://calls/22222222-2222-4222-8222-222222222222'),
      permission('resolve', 'read', 'mcp-skill://resolve/docs/item'),
      permission('load', 'read', 'mcp-skill://load/docs/item'.replaceAll('/', '\\')),
      permission('asset', 'read', 'mcp-skill://file/docs/item/example.txt'),
      permission('file'),
    ];
    expect(await Promise.all(requests.map((request) => controller.accept(request)))).toEqual([
      true, false, false, false, false, false, true,
    ]);
    expect(reply.mock.calls).toEqual([['ordinary', 'allow'], ['file', 'allow']]);
    expect(controller.inFlight()).toBe(0);
    expect(toast).not.toHaveBeenCalled();
  });

  it('never sends an automatic reply to a deep workspace history search', async () => {
    const { reply, toast, runtime } = harness();
    const controller = createAutoAcceptController(runtime);
    expect(await controller.accept(permission('deep', 'read', 'history://search/deep'))).toBe(false);
    expect(reply).not.toHaveBeenCalled();
    expect(toast).not.toHaveBeenCalled();
    expect(controller.inFlight()).toBe(0);
  });

  it('stays silent when the request was already resolved (delivered = false)', async () => {
    const reply = vi.fn(async () => false);
    const toast = vi.fn();
    const controller = createAutoAcceptController({ reply, toast });
    await expect(controller.accept(permission('stale-request'))).resolves.toBe(false);
    expect(reply).toHaveBeenCalledWith('stale-request', 'allow');
    expect(toast).not.toHaveBeenCalled();
    expect(controller.inFlight()).toBe(0);
  });

  it('toasts the existing error copy once when the auto-approval IPC call fails', async () => {
    const reply = vi.fn(async () => {
      throw new Error('host bridge unavailable');
    });
    const toast = vi.fn();
    const controller = createAutoAcceptController({ reply, toast });
    await expect(controller.accept(permission('req-fail'))).resolves.toBe(false);
    expect(toast).toHaveBeenCalledTimes(1);
    expect(toast).toHaveBeenCalledWith('error', AUTO_ACCEPT_ERROR_TOAST);
    expect(AUTO_ACCEPT_ERROR_TOAST).toBe(
      'Could not auto-accept the permission request — try again.',
    );
    expect(controller.inFlight()).toBe(0);
  });

  it('coalesces overlapping failures into one error toast and toasts again after the burst settles', async () => {
    const first = deferred<boolean>();
    const second = deferred<boolean>();
    const third = deferred<boolean>();
    const pending = [first, second, third];
    const reply = vi.fn(() => {
      const next = pending.shift();
      if (next === undefined) throw new Error('unexpected extra reply');
      return next.promise;
    });
    const toast = vi.fn();
    const controller = createAutoAcceptController({ reply, toast });

    const inFlight = [
      controller.accept(permission('a')),
      controller.accept(permission('b')),
      controller.accept(permission('c')),
    ];
    expect(controller.inFlight()).toBe(3);
    first.reject(new Error('bridge down'));
    second.reject(new Error('bridge down'));
    third.reject(new Error('bridge down'));
    await expect(Promise.all(inFlight)).resolves.toEqual([false, false, false]);
    expect(toast).toHaveBeenCalledTimes(1);
    expect(toast).toHaveBeenCalledWith('error', AUTO_ACCEPT_ERROR_TOAST);
    expect(controller.inFlight()).toBe(0);

    // Once the burst has settled, a later failure reports again.
    reply.mockImplementationOnce(async () => {
      throw new Error('bridge still down');
    });
    await expect(controller.accept(permission('later'))).resolves.toBe(false);
    expect(toast).toHaveBeenCalledTimes(2);
  });

  it('does not let a success in the same in-flight burst hide a sibling failure', async () => {
    const ok = deferred<boolean>();
    const failed = deferred<boolean>();
    const reply = vi
      .fn<(requestId: string, decision: PermissionDecision) => Promise<boolean>>()
      .mockImplementationOnce(() => ok.promise)
      .mockImplementationOnce(() => failed.promise);
    const toast = vi.fn();
    const controller = createAutoAcceptController({ reply, toast });

    const accepted = controller.accept(permission('ok'));
    const rejected = controller.accept(permission('failed'));
    ok.resolve(true);
    failed.reject(new Error('bridge down'));
    await expect(accepted).resolves.toBe(true);
    await expect(rejected).resolves.toBe(false);
    expect(reply.mock.calls).toEqual([
      ['ok', 'allow'],
      ['failed', 'allow'],
    ]);
    expect(toast).toHaveBeenCalledTimes(1);
    expect(toast).toHaveBeenCalledWith('error', AUTO_ACCEPT_ERROR_TOAST);
  });

  it('never emits info/success toasts for auto-accepted actions', async () => {
    const { toast, runtime } = harness();
    const controller = createAutoAcceptController(runtime);
    const requests: readonly { id: string; action: PermissionAction }[] = [
      { id: 'one', action: 'edit' },
      { id: 'two', action: 'shell' },
      { id: 'three', action: 'read' },
      { id: 'four', action: 'webfetch' },
    ];
    for (const request of requests) {
      await controller.accept(permission(request.id, request.action));
    }
    expect(toast).not.toHaveBeenCalled();
    const kinds = toast.mock.calls.map((call) => call[0]);
    expect(kinds).not.toContain('info');
    expect(kinds).not.toContain('success');
  });
});
