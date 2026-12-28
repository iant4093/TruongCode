import type { AgentEvent, MessageDto, SessionDetail, WorkspaceSnapshot } from '../contract';
import type { WorkbenchState } from './workbench';
import { matchesRestoredSnapshot, type ClosedOwner } from './closedTabHistory';
import { normalizeSessionId } from './sessionMentions';
import { validAccessWorkspace } from './workspaceAccess';

export type ExternalPrompt = Extract<AgentEvent, { type: 'external_prompt' }>;
// The independent chat window imposes a smaller bound. Paired prompts
// can use the host's full JSON request allowance.
const MAX_BYTES = 2 * 1024 * 1024;
const RECENT_IDS = 256;
const encoder = new TextEncoder();

function canonicalId(id: string): boolean {
  return typeof id === 'string' && id.length === 36 && normalizeSessionId(id) === id &&
    id !== '00000000-0000-0000-0000-000000000000';
}

/** A delayed response can justify a return to a previous root only when it
 * identifies one primary chat in the actual displayed workspace. */
export function verifiedHistoryDisplay(snapshot: WorkspaceSnapshot, id: string, expected?: ClosedOwner) {
  const row = snapshot.session;
  if (!row || !canonicalId(id) || !validAccessWorkspace(snapshot.workspace_path) ||
      !Number.isSafeInteger(row.created_at) || row.created_at <= 0 ||
      snapshot.sessions.filter(session => session.id === id).length !== 1) return false;
  return !!matchesRestoredSnapshot(snapshot, id, expected ?? {
    workspace: snapshot.workspace_path, createdAt: row.created_at,
  });
}

/** A native resolution can retire the visible form before its reply IPC
 * settles. Keep the display stable through both, without holding answers. */
export class DisplayReviews {
  private readonly sending = new Set<'permission' | 'question' | 'secret'>();
  private readonly waiting = new Set<() => void>();

  observe<T>(kind: 'permission' | 'question' | 'secret', report: (progress: T | null) => void) {
    return (progress: T | null) => {
      if (progress) this.sending.add(kind);
      else this.sending.delete(kind);
      report(progress);
      this.check();
    };
  }

  get delivering() { return this.sending.size > 0; }

  wait(blocked: () => boolean) {
    return new Promise<void>(resolve => {
      const ready = () => {
        if (blocked()) return;
        this.waiting.delete(ready);
        resolve();
      };
      this.waiting.add(ready);
      ready();
    });
  }

  check() {
    for (const ready of this.waiting) ready();
  }
}

/** A refresh after a decision is a read of the host display, not permission
 * to adopt a different chat or a recycled ID. Include workers opened from Home. */
export function sameHandoffTarget(receipt: WorkspaceSnapshot, current: WorkspaceSnapshot, id: string | null) {
  if (!validAccessWorkspace(receipt.workspace_path) || current.workspace_path !== receipt.workspace_path) return false;
  // A new thread has no persisted owner yet. Neither its creation response
  // nor a later display read may bring in a transcript from another chat.
  if (id === null) return [receipt, current].every(view => view.session === null && view.messages.length === 0);
  const chat = receipt.session;
  if (!chat || chat.id !== id || !canonicalId(id) || !Number.isSafeInteger(chat.created_at) ||
      chat.created_at <= 0 ||
      (chat.parent_id !== null && (!canonicalId(chat.parent_id) || chat.parent_id === id))) return false;
  return [receipt, current].every(view => {
    const rows = view.sessions.filter(row => row.id === id);
    return rows.length === 1 && view.session?.id === id &&
      [view.session, rows[0]].every(row => row.created_at === chat.created_at && row.parent_id === chat.parent_id) &&
      view.messages.every(message => message.session_id === id);
  });
}

/** This event has no authority to create a chat, change workspace, infer a
 * parent or authorize a navigation. The visible workbench owns the roster. */
export function validExternalPrompt(board: WorkbenchState, event: ExternalPrompt): boolean {
  const { session_id: id, message_id: message, text } = event;
  if (event.workspace_path !== board.workspacePath || !validAccessWorkspace(board.workspacePath) ||
      !canonicalId(id) || !canonicalId(message) || id === message ||
      typeof text !== 'string' || text.length > MAX_BYTES || !text.trim() ||
      /[\u0000\ud800-\udfff]/u.test(text) || encoder.encode(text).length > MAX_BYTES) return false;
  const active = board.activeSession;
  if ((board.activeSessionId === id) !== (active?.id === id)) return false;
  let known = active?.id === id;
  if (known && active?.parent_id !== null) return false;
  for (const row of board.sessions) {
    if (row.id !== id) continue;
    if (row.parent_id !== null) return false;
    known = true;
  }
  return known;
}

/** A long transcript refresh must not evict recent hidden admissions.
 * Keep only bounded message identities, never text or message objects. */
export interface PromptReceipts {
  delivered: readonly string[];
  hydrated: readonly string[];
}

export function recentReceipts(
  previous: PromptReceipts | undefined, messages: readonly MessageDto[] | string,
): PromptReceipts | undefined {
  if (typeof messages === 'string') {
    return {
      delivered: [...(previous?.delivered ?? []).slice(1 - RECENT_IDS), messages],
      hydrated: previous?.hydrated ?? [],
    };
  }
  const ids = new Set(previous?.hydrated);
  for (let i = Math.max(0, messages.length - RECENT_IDS); i < messages.length; i++) {
    const message = messages[i];
    if (message.role === 'user' && canonicalId(message.id)) ids.add(message.id);
  }
  if (ids.size === (previous?.hydrated.length ?? 0)) return previous;
  return { delivered: previous?.delivered ?? [], hydrated: Array.from(ids).slice(-RECENT_IDS) };
}

/** A load started before admission can report an idle detail while the
 * receiving session already has a live reply. Preserve concurrent roots,
 * including the sender if the user is switching away from a live turn. */
export function keepAdmittedTurns(detail: SessionDetail, admitted: readonly string[]): SessionDetail {
  const ids = new Set(detail.running_session_ids ??
    (detail.running_session_id ? [detail.running_session_id] : []));
  const target = detail.session.id;
  for (const id of admitted) {
    if (id !== target || detail.session.parent_id === null) ids.add(id);
  }
  const busy = detail.busy === true || (detail.session.parent_id === null && admitted.includes(target));
  if (busy) ids.add(target);
  return {
    ...detail, busy, running_session_ids: [...ids],
    running_session_id: busy ? target : detail.running_session_id ?? ids.values().next().value ?? null,
  };
}
