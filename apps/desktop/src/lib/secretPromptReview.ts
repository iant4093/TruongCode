import type { EnvSecretScope, PendingSecretRequest } from '../contract';
import { isSecretRequestResolvedPayload } from './secretPrompt';

export type SecretOwner = { root: string; workspace: string };
export type SecretChoice = EnvSecretScope | 'skip';
export type SecretSubmitResult = boolean | 'reenter';

export interface SecretReview {
  readonly request: PendingSecretRequest;
  readonly owner: SecretOwner | null;
  readonly key: number;
  readonly conflicted: boolean;
}

export function sameSecretOwner(a: SecretOwner | null, b: SecretOwner | null): boolean {
  return a === b || (!!a && !!b && a.root === b.root && a.workspace === b.workspace);
}

/** Keep a single keyboard owner. A new dialog waits for the one already
 * being reviewed. Never remount the password control for a queued arrival,
 * always replace it when the request or its verified workspace changes. */
export function nextSecretReview(
  previous: SecretReview | null,
  request: PendingSecretRequest | undefined,
  owner: SecretOwner | null,
  permissionOpen: boolean,
  conflicted: boolean,
  key: number,
): SecretReview | null {
  if (!request || (permissionOpen && previous?.request !== request)) return null;
  if (previous?.request === request && previous.conflicted === conflicted &&
      sameSecretOwner(previous.owner, owner)) return previous;
  return { key, request, owner, conflicted };
}

/** A set receipt names the scope actually chosen. A skip or cancellation
 * names the scope originally requested, regardless of any unsubmitted edit. */
export function matchesSecretReceipt(
  request: PendingSecretRequest,
  payload: unknown,
  choice?: SecretChoice,
): boolean {
  if (!isSecretRequestResolvedPayload(payload) ||
      payload.id !== request.id || payload.name !== request.name) return false;
  if (payload.status === 'set') return payload.scope === (choice ?? request.scope);
  if (payload.scope !== request.scope) return false;
  return !choice || (choice === 'skip' && payload.status === 'skipped');
}
