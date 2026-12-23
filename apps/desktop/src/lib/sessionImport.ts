import type { OpenCodeImportReview, SessionImportOwner, WorkspaceSnapshot } from '../contract';

export interface SessionImport {
  owner: SessionImportOwner;
  anchor: HTMLElement | null;
  mount: number;
  review?: OpenCodeImportReview;
  committing?: boolean;
}

const ticketFormat = /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i;

export function importTicket(value: unknown) {
  if (!value || typeof value !== 'object' || !Object.hasOwn(value, 'ticket')) return;
  const ticket = (value as Record<string, unknown>).ticket;
  if (typeof ticket === 'string' && ticketFormat.test(ticket) &&
      ticket !== '00000000-0000-0000-0000-000000000000') return ticket;
}

function count(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

/** Never display arbitrary file metadata or echo native error strings. */
export function checkedSessionImport(value: unknown): OpenCodeImportReview | undefined {
  const ticket = importTicket(value);
  if (!ticket || !value || typeof value !== 'object' || Array.isArray(value) ||
      Object.keys(value).length !== (Object.hasOwn(value, 'recordings') ? 6 : 5) ||
      !['messages', 'images', 'documents', 'attachmentBytes'].every((key) => Object.hasOwn(value, key))) return;
  const { messages, images, documents, attachmentBytes } = value as Record<string, unknown>;
  const recordings = Object.hasOwn(value, 'recordings') ? (value as Record<string, unknown>).recordings : 0;
  if (!count(messages) || !messages || !count(images) || !count(documents) || !count(attachmentBytes) ||
      !count(recordings) || images > attachmentBytes - documents - recordings ||
      (images + documents + recordings === 0) !== (attachmentBytes === 0)) return;
  return { ticket, messages, images, documents, attachmentBytes, ...(recordings ? { recordings } : {}) };
}

/** A creation event can update the sidebar before the command returns.
 * Only the receipt for a new primary chat selects it. */
export function matchesSessionImport(snapshot: WorkspaceSnapshot, owner: SessionImportOwner) {
  const row = snapshot?.session;
  return !!row && snapshot.workspace_path === owner.workspacePath && row.parent_id === null &&
    typeof row.id === 'string' && !!row.id.trim() && row.id !== owner.sessionId &&
    Number.isSafeInteger(row.created_at) &&
    Array.isArray(snapshot.sessions) && snapshot.sessions.some((entry) =>
      entry.id === row.id && entry.created_at === row.created_at && entry.parent_id === null) &&
    Array.isArray(snapshot.messages);
}
