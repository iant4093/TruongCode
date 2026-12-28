// Pure helpers for exporting a session to a real `.json` file (T20): the
// default filename derived from the session title, the default path inside the
// workspace, and the saved-toast copy. No DOM/Tauri so they stay unit-testable;
// the actual save dialog + atomic write live in `contract.ts`/Rust.

import type { ChatWindowTarget, SessionExportTarget } from '../contract';
import { chatWindowTarget, sameChatWindowTarget } from './chatWindow';
import type { WorkbenchState } from './workbench';

type ExportBoard = Pick<WorkbenchState, 'workspacePath' | 'sessions' | 'activeSession' | 'activeSessionId' | 'turns'>;

export function hasVisibleRecording(board: ExportBoard, sessionId: string) {
  return sessionId === board.activeSessionId && board.turns.some((turn) =>
    turn.request?.attachments?.some((file) => 'kind' in file && file.kind === 'recording'));
}

export function exportOwner(board: ExportBoard, target: SessionExportTarget) {
  if (target.workspace !== board.workspacePath) return null;
  const active = target.sessionId === board.activeSessionId ? board.activeSession : null;
  if (active && (active.id !== target.sessionId || active.created_at !== target.createdAt)) return null;
  const rows = board.sessions.filter((session) => session.id === target.sessionId);
  if (rows.length > 1 || (rows.length && rows[0].created_at !== target.createdAt)) return null;
  return rows[0] ?? active;
}

/** Like the detached transcript, this copy belongs only to the visible
 * primary chat. Reject duplicate rows even when both look identical. */
export function openCodeExportTarget(
  state: Parameters<typeof chatWindowTarget>[0] & { board: ExportBoard },
  origin: ChatWindowTarget | null,
): SessionExportTarget | null {
  if (!origin || !sameChatWindowTarget(origin, chatWindowTarget(state))) return null;
  const { sessionId, workspacePath: workspace, createdAt } = origin;
  if (state.overview && state.overview.sessions.filter(row => row.id === sessionId).length > 1) return null;
  const target = { sessionId, workspace, createdAt };
  return exportOwner(state.board, target) ? target : null;
}

/** Longest title stem kept in a default export filename (Unicode code points). */
export const SESSION_EXPORT_NAME_MAX_CHARS = 80;

/** Windows device names cannot be used as a file name (even with an extension). */
const WINDOWS_RESERVED_STEM = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/i;

/**
 * Deterministic, filesystem-safe default filename for a session export:
 * `<sanitized-title>.json`. Path separators, control characters and characters
 * Windows/macOS reject (`\ / : * ? " < > |`) become spaces, `..` runs are
 * neutralized, whitespace collapses, leading/trailing dots/spaces are trimmed,
 * the stem is capped at 80 code points and reserved device names are prefixed.
 * Empty/unsafe titles fall back to `session.json`.
 */
export function sessionExportFilename(title: string): string {
  const cleaned = title
    .normalize('NFC')
    .replace(/[\u0000-\u001f\u007f]/g, ' ')
    .replace(/[\\/:*?"<>|]/g, ' ')
    .replace(/\.{2,}/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/^[.\s]+|[.\s]+$/g, '');
  const capped = Array.from(cleaned)
    .slice(0, SESSION_EXPORT_NAME_MAX_CHARS)
    .join('')
    .replace(/[.\s]+$/g, '');
  const stem = capped.length > 0 ? capped : 'session';
  const safeStem = WINDOWS_RESERVED_STEM.test(stem) ? `session-${stem}` : stem;
  return `${safeStem}.json`;
}

/**
 * Default save-dialog path: the export filename inside the current workspace
 * (so the native dialog opens in the project the thread belongs to), or just
 * the filename when no workspace is known. Trailing separators are collapsed.
 */
export function defaultSessionExportPath(workspacePath: string, title: string): string {
  const filename = sessionExportFilename(title);
  const workspace = workspacePath.trim();
  if (workspace.length === 0) return filename;
  const base = workspace.replace(/[\\/]+$/, '');
  if (base.length > 0) return `${base}/${filename}`;
  // Root workspace (`/` or `///`): keep the leading separator so the default
  // path stays absolute; a Windows `C:\` root keeps its drive (`C:/name.json`).
  return `${workspace[0] === '\\' ? '\\' : '/'}${filename}`;
}

/** Final path segment for `/`- or `\`-separated paths (display in the toast). */
export function exportPathBasename(path: string): string {
  const parts = path.split(/[\\/]/).filter((part) => part.length > 0);
  return parts.length > 0 ? (parts[parts.length - 1] as string) : path;
}

/** Success toast after the backend confirms the final written path. */
export function sessionExportSavedToast(savedPath: string, format: 'json' | 'markdown' = 'json'): string {
  const label = format === 'markdown' ? 'Markdown' : 'Session JSON';
  return `${label} saved to ${exportPathBasename(savedPath)}.`;
}

/**
 * T58: success toast after a session export file imports as a new thread.
 * Untitled/blank titles fall back to `Untitled`; the message count is clamped
 * to a non-negative integer and pluralized.
 */
export function sessionImportSuccessToast(title: string, messageCount: number): string {
  const name = title.trim().length > 0 ? title.trim() : 'Untitled';
  const count = Math.max(0, Math.trunc(messageCount));
  return `Imported “${name}” (${count} ${count === 1 ? 'message' : 'messages'}).`;
}

/** Keep the row busy through navigation, picker dismissal and the final write. */
export async function withSessionExport(
  pending: Set<string>,
  id: string,
  save: () => Promise<void>,
): Promise<void> {
  if (pending.has(id)) return;
  pending.add(id);
  try {
    await save();
  } finally {
    pending.delete(id);
  }
}
