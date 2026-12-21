// T111 pure tests for the masked write-only `request_secret` prompt helpers:
// payload guards, the pending queue reducer (upsert/resolve/reconcile), scope
// normalization, value validation mirroring T107 and the write-only helper
// copy. No DOM, no Tauri, no secret values stored or logged.
import { describe, expect, it } from 'vitest';
import type { PendingSecretRequest, SecretRequestResolvedEvent } from '../contract';
import {
  SECRET_PROMPT_HELPER,
  applySecretRequestResolved,
  checkedSecretQueue,
  initialSecretRequestsState,
  isNewSecretRequestArrival,
  isPendingSecretRequestPayload,
  isSecretRequestResolvedPayload,
  isSecretScope,
  normalizeSecretScope,
  reconcileSecretRequests,
  sameSecretRequest,
  secretPromptDescription,
  secretPromptHeading,
  secretPromptScopeHint,
  secretPromptScopeLabel,
  secretRequestedScopeNote,
  upsertPendingSecretRequest,
  validateSecretPromptValue,
} from '../lib/secretPrompt';
import { matchesSecretReceipt, nextSecretReview } from '../lib/secretPromptReview';

function pending(overrides: Partial<PendingSecretRequest> = {}): PendingSecretRequest {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    session_id: '22222222-2222-4222-8222-222222222222',
    call_id: 'call-secret-1',
    name: 'DEPLOY_TOKEN',
    reason: 'needed for the deploy script',
    scope: 'project',
    created_at: 1_800_000_000_000,
    ...overrides,
  };
}

function resolved(overrides: Partial<SecretRequestResolvedEvent> = {}): SecretRequestResolvedEvent {
  return {
    id: pending().id,
    status: 'set',
    name: 'DEPLOY_TOKEN',
    scope: 'project',
    ...overrides,
  };
}

describe('secret prompt payload guards', () => {
  it('accepts a well-formed pending request with or without a reason', () => {
    expect(isPendingSecretRequestPayload(pending())).toBe(true);
    expect(isPendingSecretRequestPayload(pending({ reason: undefined }))).toBe(true);
    expect(isPendingSecretRequestPayload(pending({ scope: 'global' }))).toBe(true);
  });

  it('rejects malformed pending payloads (missing ids/name/timestamp or bad scope)', () => {
    for (const bad of [
      null,
      undefined,
      'DEPLOY_TOKEN',
      {},
      pending({ id: '' }),
      pending({ session_id: '' }),
      pending({ call_id: 42 as unknown as string }),
      pending({ name: '' }),
      pending({ created_at: Number.NaN }),
      pending({ scope: 'workspace' as unknown as PendingSecretRequest['scope'] }),
      pending({ reason: 7 as unknown as string }),
    ]) {
      expect(isPendingSecretRequestPayload(bad), JSON.stringify(bad)).toBe(false);
    }
  });

  it('accepts every resolution status and rejects unknown ones', () => {
    for (const status of ['set', 'skipped', 'cancelled'] as const) {
      expect(isSecretRequestResolvedPayload(resolved({ status }))).toBe(true);
    }
    for (const bad of [
      null,
      {},
      resolved({ id: '' }),
      resolved({ status: 'answered' as unknown as SecretRequestResolvedEvent['status'] }),
      resolved({ scope: 'session' as unknown as SecretRequestResolvedEvent['scope'] }),
      resolved({ name: 3 as unknown as string }),
    ]) {
      expect(isSecretRequestResolvedPayload(bad), JSON.stringify(bad)).toBe(false);
    }
  });

  it('normalizes scopes to project/global with project as the default', () => {
    expect(isSecretScope('project')).toBe(true);
    expect(isSecretScope('global')).toBe(true);
    expect(isSecretScope('session')).toBe(false);
    expect(normalizeSecretScope('global')).toBe('global');
    expect(normalizeSecretScope('project')).toBe('project');
    expect(normalizeSecretScope(undefined)).toBe('project');
    expect(normalizeSecretScope('nonsense')).toBe('project');
  });
});

describe('secret request queue reducer', () => {
  it('queues new requests FIFO, ignores duplicate ids and clears the inline error', () => {
    const first = pending();
    const second = pending({
      id: '33333333-3333-4333-8333-333333333333',
      call_id: 'call-secret-2',
      name: 'SECOND_TOKEN',
      scope: 'global',
      reason: undefined,
    });
    let state = initialSecretRequestsState();
    expect(isNewSecretRequestArrival(state, first.id)).toBe(true);
    state = upsertPendingSecretRequest(state, first);
    expect(isNewSecretRequestArrival(state, first.id)).toBe(false);
    const duplicate = upsertPendingSecretRequest(state, first);
    expect(duplicate).toBe(state);
    state = { ...state, error: 'old error' };
    state = upsertPendingSecretRequest(state, second);
    expect(state.pending.map((entry) => entry.id)).toEqual([first.id, second.id]);
    expect(state.error).toBeNull();
    expect(state.pending[1].scope).toBe('global');
  });

  it('removes the resolved request, clears busy/error and ignores unknown ids', () => {
    const first = pending();
    const second = pending({ id: '33333333-3333-4333-8333-333333333333', name: 'SECOND_TOKEN' });
    let state = initialSecretRequestsState();
    state = upsertPendingSecretRequest(state, first);
    state = upsertPendingSecretRequest(state, second);
    state = { ...state, busyId: first.id, error: 'host error' };
    const after = applySecretRequestResolved(state, resolved({ id: first.id }));
    expect(after.pending.map((entry) => entry.id)).toEqual([second.id]);
    expect(after.busyId).toBeNull();
    expect(after.error).toBe('host error');
    const last = applySecretRequestResolved(after, resolved({ id: second.id, status: 'skipped' }));
    expect(last.pending).toEqual([]);
    expect(last.error).toBeNull();
    const unknown = applySecretRequestResolved(last, resolved({ id: 'unknown' }));
    expect(unknown).toBe(last);
    // A stale result clears busyId if it was for the same id even when the
    // entry was already removed by an event.
    expect(applySecretRequestResolved(state, resolved({ id: 'other' })).busyId).toBe(first.id);
  });

  it('reconciles with the host queue, preserving identity when unchanged and dropping unknown entries', () => {
    const first = pending();
    const second = pending({ id: '33333333-3333-4333-8333-333333333333', name: 'SECOND_TOKEN' });
    let state = initialSecretRequestsState();
    state = upsertPendingSecretRequest(state, first);
    state = { ...state, busyId: first.id, error: 'err' };
    const same = reconcileSecretRequests(state, [first]);
    expect(same).toBe(state);
    // A reason-only change is a real change; the host order wins.
    const changed = reconcileSecretRequests(state, [{ ...first, reason: undefined }]);
    expect(changed.pending[0].reason).toBeUndefined();
    expect(changed.busyId).toBe(first.id);
    const reordered = reconcileSecretRequests(state, [second, first]);
    expect(reordered.pending.map((entry) => entry.id)).toEqual([second.id, first.id]);
    expect(reordered.busyId).toBe(first.id);
    expect(reordered.error).toBe('err');
    const busyDropped = reconcileSecretRequests({ ...state, busyId: second.id }, [first]);
    expect(busyDropped.busyId).toBeNull();
    const emptied = reconcileSecretRequests(reordered, []);
    expect(emptied.pending).toEqual([]);
    expect(emptied.error).toBeNull();
  });
});

describe('secret prompt copy and validation', () => {
  it('uses the exact write-only helper line', () => {
    expect(SECRET_PROMPT_HELPER).toBe(
      'Saved to the local secret store. The model only sees that it was set.',
    );
  });

  it('labels scopes and builds metadata-only copy', () => {
    expect(secretPromptScopeLabel('project')).toBe('Project');
    expect(secretPromptScopeLabel('global')).toBe('Global');
    expect(secretPromptScopeHint('project')).toContain('Only this workspace');
    expect(secretPromptScopeHint('global')).toContain('Every workspace');
    expect(secretPromptHeading({ name: 'DEPLOY_TOKEN' })).toBe(
      'Secret required — DEPLOY_TOKEN',
    );
    expect(secretPromptDescription({ name: 'DEPLOY_TOKEN' })).toContain('DEPLOY_TOKEN');
    expect(
      secretPromptDescription({ name: 'DEPLOY_TOKEN', reason: 'needed for the deploy script' }),
    ).toContain('Reason: needed for the deploy script');
    expect(secretRequestedScopeNote('global')).toContain('requested Global scope');
    // Copy never contains a secret value placeholder or hidden content.
    expect(secretPromptDescription({ name: 'DEPLOY_TOKEN' })).not.toContain('value:');
  });

  it('mirrors T107 value validation (empty, whitespace, NUL, 16 KiB) and never trims', () => {
    expect(validateSecretPromptValue('')).toBe('Enter a secret value.');
    expect(validateSecretPromptValue('   \t\n ')).toBe('The value cannot be only whitespace.');
    expect(validateSecretPromptValue('has\0nul')).toBe('The value cannot contain a NUL character.');
    expect(validateSecretPromptValue('x'.repeat(16 * 1024 + 1))).toBe(
      'The value is too large (max 16 KiB).',
    );
    // Exact 16 KiB is accepted; surrounding whitespace is preserved (no trim).
    expect(validateSecretPromptValue('x'.repeat(16 * 1024))).toBeNull();
    expect(validateSecretPromptValue('  padded value  ')).toBeNull();
    expect(validateSecretPromptValue('s3cr3t-value')).toBeNull();
  });
});

describe('Secret request and receipt identity', () => {
  it('captures only immutable public metadata while preserving identity across a live queue merge', () => {
    const source = { ...pending(), extra: 'ignored', value: 'test-only field' };
    const state = upsertPendingSecretRequest(initialSecretRequestsState(), source);
    const original = state.pending[0];
    expect(Object.isFrozen(original)).toBe(true);
    expect(Object.keys(original)).not.toContain('value');
    expect(JSON.stringify(state)).not.toContain('test-only field');
    source.name = 'MUTATED';
    expect(original.name).toBe('DEPLOY_TOKEN');
    const another = pending({ id: 'next', call_id: 'new' });
    const queue = checkedSecretQueue([pending(), another], state.pending)!;
    expect(queue[0]).toBe(original);
    expect(reconcileSecretRequests(state, queue).pending[0]).toBe(original);
    expect(checkedSecretQueue([], [original])).toEqual([]);
  });

  it('never treats conflicting or malformed snapshots as an absent or retryable request', () => {
    const original = pending();
    for (const change of [
      { name: 'DIFFERENT' }, { session_id: 'different-chat' }, { reason: 'changed' },
      { created_at: original.created_at + 1 }, { scope: 'global' as const }, { call_id: 'changed' },
    ]) {
      const altered = { ...original, ...change };
      expect(sameSecretRequest(original, altered)).toBe(false);
      expect(checkedSecretQueue([altered], [original])).toBeUndefined();
    }
    for (const invalid of [
      {}, null, [original, original], [null], [pending({ name: 'not a variable' })],
      [pending({ created_at: 1.5 })], Array.from({ length: 9 }, (_, i) => pending({ id: String(i) })),
    ]) {
      expect(checkedSecretQueue(invalid, [original])).toBeUndefined();
    }
  });

  it('checks the selected scope on set and requested scope on skip or cancel', () => {
    const original = pending();
    const chosen = resolved({ scope: 'global' });
    expect(matchesSecretReceipt(original, chosen, 'global')).toBe(true);
    expect(matchesSecretReceipt(original, chosen, 'project')).toBe(false);
    expect(matchesSecretReceipt(original, chosen, 'skip')).toBe(false);
    expect(matchesSecretReceipt(original, chosen)).toBe(false);
    for (const wrong of [resolved({ id: 'other' }), resolved({ name: 'OTHER' }), null,
      resolved({ status: 'cancelled' }), resolved({ status: 'skipped' })]) {
      expect(matchesSecretReceipt(original, wrong, 'project')).toBe(false);
    }
    expect(matchesSecretReceipt(original, resolved({ status: 'skipped' }), 'skip')).toBe(true);
    expect(matchesSecretReceipt(original, resolved({ status: 'cancelled' }))).toBe(true);
    expect(matchesSecretReceipt(original, resolved({ status: 'cancelled', scope: 'global' }))).toBe(false);
  });

  it('keeps one dialog at a time and changes identity on a moved owner or a different exact request', () => {
    const original = pending();
    const owner = { workspace: '/work', root: 'chat' };
    expect(nextSecretReview(null, original, owner, true, false, 1)).toBeNull();
    const live = nextSecretReview(null, original, owner, false, false, 1)!;
    expect(nextSecretReview(live, original, { ...owner }, true, false, 2)).toBe(live);
    expect(nextSecretReview(live, pending(), owner, true, false, 2)).toBeNull();
    expect(nextSecretReview(live, pending(), owner, false, false, 2)).not.toBe(live);
    expect(nextSecretReview(live, original, owner, false, true, 2)).not.toBe(live);
    for (const moved of [null, { ...owner, root: 'new' }, { ...owner, workspace: '/new' }]) {
      expect(nextSecretReview(live, original, moved, false, false, 2)).not.toBe(live);
    }
  });
});
