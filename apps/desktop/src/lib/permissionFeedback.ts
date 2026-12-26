import type { PermissionRequest } from '../contract';
import { permissionActionLabel } from './permission';

export const MAX_FEEDBACK_BYTES = 512;
const invalid = /[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b-\u200f\u2028-\u202e\u2060-\u206f\ud800-\udfff\ufeff\ufff9-\ufffb\u{e0000}-\u{e007f}]/u;
const uuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const hidden = /^(?:[*•]+|\[redacted\]|\[hidden\]|<redacted>|<hidden>)$/i;

function identity(value: string) {
  return typeof value === 'string' && uuid.test(value) && value !== '00000000-0000-0000-0000-000000000000';
}

export function visibleFeedbackRequest(request: PermissionRequest) {
  if (!identity(request.id) || !identity(request.session_id) ||
      !permissionActionLabel(request.action) || typeof request.target !== 'string') return false;
  // Only check for something visible. A target never supplies the note,
  // recipient, or any other part of either command.
  const visible = request.target.replace(/[\p{C}\p{Z}\p{M}]/gu, '');
  return !!visible && !hidden.test(visible);
}

/** Keep drafts local. Match the native byte cap before trimming, and never
 * let UTF-8 encoding replace an unpaired surrogate in a submitted note. */
export function permissionFeedback(value: string) {
  const bytes = new TextEncoder().encode(value).byteLength;
  const error = invalid.test(value) ? 'Use one line without control or invisible formatting characters.'
    : bytes > MAX_FEEDBACK_BYTES ? 'Shorten the note to 512 UTF-8 bytes or fewer.' : '';
  return { bytes, error, text: error ? '' : value.trim() };
}

export interface FeedbackOption {
  check: () => Promise<boolean>;
  deny: (value: string) => Promise<{ ok: boolean; message?: string }>;
}
