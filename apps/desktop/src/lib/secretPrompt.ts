// T111 — pure helpers for the masked, write-only `request_secret` prompt.
//
// The Rust host owns the pending-request lifecycle (see
// `apps/desktop/src-tauri/src/secret_requests.rs`); this module keeps the
// frontend deterministic and testable: shape guards for Tauri payloads, the
// pending queue reducer, scope helpers and value validation that mirrors the
// T107 store rules (the host validates again).
//
// Nothing here stores, logs or reads a secret value beyond the in-flight form
// value passed by the modal. The modal reads the native input once to send
// it to `answer_secret_request` and clears the field on save or close.
import type {
  EnvSecretScope,
  PendingSecretRequest,
  SecretRequestResolvedEvent,
} from '../contract';
import { SECRET_NAME_PATTERN, SECRET_SCOPE_META, validateSecretValue } from './secrets';

/** The exact write-only helper line shown under the masked input. */
export const SECRET_PROMPT_HELPER =
  'Saved to the local secret store. The model only sees that it was set.';

/** App-level state of the pending secret-request queue. The typed value lives in the modal. */
export interface SecretRequestsState {
  /** Pending secret requests in arrival order; the modal shows the first. */
  pending: PendingSecretRequest[];
  /** Request id with a save/skip command in flight (null when idle). */
  busyId: string | null;
  /** Last backend error for the active request (shown inline in the modal). */
  error: string | null;
}

export function initialSecretRequestsState(): SecretRequestsState {
  return { pending: [], busyId: null, error: null };
}

/** True when `scope` is a valid wire scope (`project` / `global`). */
export function isSecretScope(scope: unknown): scope is EnvSecretScope {
  return scope === 'project' || scope === 'global';
}

/** Normalize an unknown scope to a valid one; defaults to `project` (the host default). */
export function normalizeSecretScope(scope: unknown): EnvSecretScope {
  return isSecretScope(scope) ? scope : 'project';
}

/** True when `value` looks like a `PendingSecretRequest` Tauri payload. */
export function isPendingSecretRequestPayload(value: unknown): value is PendingSecretRequest {
  if (typeof value !== 'object' || value === null) return false;
  const candidate = value as Record<string, unknown>;
  if (typeof candidate.id !== 'string' || candidate.id.length === 0) return false;
  if (typeof candidate.session_id !== 'string' || candidate.session_id.length === 0) return false;
  if (typeof candidate.call_id !== 'string') return false;
  if (typeof candidate.name !== 'string' || !SECRET_NAME_PATTERN.test(candidate.name)) return false;
  if (!Number.isSafeInteger(candidate.created_at)) {
    return false;
  }
  if (candidate.reason !== undefined && candidate.reason !== null && typeof candidate.reason !== 'string') {
    return false;
  }
  return isSecretScope(candidate.scope);
}

/** True when `value` looks like a `SecretRequestResolvedEvent` Tauri payload. */
export function isSecretRequestResolvedPayload(
  value: unknown,
): value is SecretRequestResolvedEvent {
  if (typeof value !== 'object' || value === null) return false;
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.id === 'string' &&
    candidate.id.length > 0 &&
    typeof candidate.name === 'string' && SECRET_NAME_PATTERN.test(candidate.name) &&
    (candidate.status === 'set' ||
      candidate.status === 'skipped' ||
      candidate.status === 'cancelled') &&
    isSecretScope(candidate.scope)
  );
}

/** Only copy the public metadata, never arbitrary fields on a bridge payload. */
function captureSecretRequest({
  id, name, session_id, call_id, scope, created_at, reason,
}: PendingSecretRequest): PendingSecretRequest {
  return Object.freeze({ id, name, session_id, call_id, scope, created_at, reason: reason ?? undefined });
}

export function sameSecretRequest(a: PendingSecretRequest, b: PendingSecretRequest): boolean {
  return a === b || (a.id === b.id && a.name === b.name && a.session_id === b.session_id &&
    a.call_id === b.call_id && a.scope === b.scope && a.created_at === b.created_at &&
    (a.reason ?? null) === (b.reason ?? null));
}

/** A malformed, duplicate or contradictory queue cannot prove absence.
 * Preserve identity across a boot snapshot racing a live request. */
export function checkedSecretQueue(
  payload: unknown,
  known: readonly PendingSecretRequest[],
): PendingSecretRequest[] | undefined {
  if (!Array.isArray(payload) || payload.length > 8) return undefined;
  const ids = new Set<string>();
  const result: PendingSecretRequest[] = [];
  for (const entry of payload) {
    if (!isPendingSecretRequestPayload(entry) || ids.has(entry.id)) return undefined;
    ids.add(entry.id);
    const current = known.find((item) => item.id === entry.id);
    if (current && !sameSecretRequest(current, entry)) return undefined;
    result.push(current ?? captureSecretRequest(entry));
  }
  return result;
}

/**
 * T69 parity: true when a `secret-requested` payload is a genuinely new arrival
 * (not a duplicate event and not one already recovered from
 * `pending_secret_requests` on reload). Only new arrivals may notify/sound.
 */
export function isNewSecretRequestArrival(state: SecretRequestsState, id: string): boolean {
  return !state.pending.some((entry) => entry.id === id);
}

/**
 * Add a `secret-requested` payload to the queue. Duplicate ids are ignored (the
 * event may race `pending_secret_requests` on reload); a fresh request clears
 * the previous inline error.
 */
export function upsertPendingSecretRequest(
  state: SecretRequestsState,
  pending: PendingSecretRequest,
): SecretRequestsState {
  if (state.pending.some((entry) => entry.id === pending.id)) return state;
  return { ...state, pending: [...state.pending, captureSecretRequest(pending)], error: null };
}

/**
 * Apply a `secret-resolved` payload / command result: remove the pending entry
 * and busy/error state for it. Unknown ids are a no-op (events can race a
 * command result).
 */
export function applySecretRequestResolved(
  state: SecretRequestsState,
  resolved: Pick<SecretRequestResolvedEvent, 'id'>,
): SecretRequestsState {
  const pending = state.pending.filter((entry) => entry.id !== resolved.id);
  if (pending.length === state.pending.length) {
    return state.busyId === resolved.id ? { ...state, busyId: null } : state;
  }
  return {
    ...state,
    pending,
    busyId: state.busyId === resolved.id ? null : state.busyId,
    error: pending.length === 0 ? null : state.error,
  };
}

/**
 * Reconcile the queue with the authoritative `pending_secret_requests` response
 * (mount/reload recovery and stale-command refresh). Host order wins; unknown
 * local entries are dropped. The modal owns the in-progress value keyed by
 * request id, so an unchanged pending request keeps what the user typed.
 */
export function reconcileSecretRequests(
  state: SecretRequestsState,
  pending: readonly PendingSecretRequest[],
): SecretRequestsState {
  const same =
    pending.length === state.pending.length &&
    pending.every((entry, index) => {
      const current = state.pending[index];
      return current !== undefined && sameSecretRequest(current, entry);
    });
  const ids = new Set(pending.map((entry) => entry.id));
  if (same) {
    // Even when the queue is unchanged, a busy id that no longer exists (the
    // command result raced a resolved event) must not stay stuck.
    return state.busyId !== null && !ids.has(state.busyId)
      ? { ...state, busyId: null }
      : state;
  }
  return {
    ...state,
    pending: pending.map((entry) =>
      state.pending.find((current) => sameSecretRequest(current, entry)) ?? captureSecretRequest(entry)),
    busyId: state.busyId !== null && ids.has(state.busyId) ? state.busyId : null,
    error: pending.length === 0 ? null : state.error,
  };
}

/**
 * Validate the value before an IPC round-trip. Mirrors the T107 store exactly
 * (`validateSecretValue`): non-empty, not all whitespace, ≤ 16 KiB, no NUL; the
 * exact bytes are preserved (never trimmed). Returns an error message or null.
 */
export function validateSecretPromptValue(value: string): string | null {
  return validateSecretValue(value);
}

/** Human label for a scope (`Project` / `Global`), mirroring Settings → Secrets. */
export function secretPromptScopeLabel(scope: EnvSecretScope): string {
  return SECRET_SCOPE_META[scope]?.label ?? scope;
}

/** Hint for a scope choice inside the modal. */
export function secretPromptScopeHint(scope: EnvSecretScope): string {
  return SECRET_SCOPE_META[scope]?.hint ?? '';
}

/**
 * Modal/heading label for one pending request. Uses metadata only (never a
 * value): e.g. `Secret required — DEPLOY_TOKEN`.
 */
export function secretPromptHeading(pending: Pick<PendingSecretRequest, 'name'>): string {
  return `Secret required — ${pending.name}`;
}

/**
 * Accessible description for the dialog. `reason` is model-authored; it is
 * rendered as text (never HTML) and is optional.
 */
export function secretPromptDescription(pending: Pick<PendingSecretRequest, 'name' | 'reason'>): string {
  const base = `The agent needs ${pending.name}. Enter the value below; it is stored write-only and never shown to the model.`;
  const reason = pending.reason?.trim();
  return reason && reason.length > 0 ? `${base} Reason: ${reason}` : base;
}

/** Requested-scope caption shown next to the scope radio group. */
export function secretRequestedScopeNote(requested: EnvSecretScope): string {
  return `The agent requested ${secretPromptScopeLabel(requested)} scope. Change it if you prefer the other scope.`;
}
