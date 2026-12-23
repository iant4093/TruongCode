import type { SessionDto, SessionForkPreview, SessionForkRequest, WorkspaceSnapshot } from '../contract';
import type { PendingAttachment } from './attachments';
import type { TurnRequest, TurnView } from './ledger';
import { promptRows, type PromptRow } from './messageNav';
import { draftTarget, recoverRequest } from './requestDraft';

export interface ForkChoice {
  request: SessionForkRequest;
  prompt?: TurnRequest;
  number?: number;
}

export interface ForkMenu {
  session: SessionDto;
  rows: PromptRow[];
  total: number;
  full: ForkChoice;
  choices: Map<string, ForkChoice>;
  promptIds: ReadonlySet<string>;
}

export interface ReviewedFork {
  ticket: string;
  choice: ForkChoice;
  count: number;
  draft: string;
  pendingAttachments: PendingAttachment[];
}

function uuid(value: unknown): value is string {
  return typeof value === 'string' && /^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/i.test(value) &&
    value !== '00000000-0000-0000-0000-000000000000';
}

/** Preserve the visible ordinal even when a private, clipped or otherwise
 * non-reusable request is omitted. Search labels never contain file bodies. */
export function forkMenu(session: SessionDto, workspace: string, turns: readonly TurnView[]): ForkMenu | null {
  if (session.parent_id !== null || !workspace || !uuid(session.id) || !Number.isSafeInteger(session.created_at)) return null;
  const full = { request: {
    workspace, session_id: session.id, session_created_at: session.created_at,
    message_id: null, message_created_at: null,
  } };
  const rows: PromptRow[] = [];
  const choices = new Map<string, ForkChoice>();
  const promptIds = new Set<string>();
  const turnIds = new Set<string>();
  let total = 0;
  for (const turn of turns) {
    if (turn.steerPending) return null;
    const prompt = turn.request;
    if (!prompt) continue;
    total++;
    if (!turn.id || turnIds.has(turn.id)) return null;
    turnIds.add(turn.id);
    if (!uuid(prompt.id)) continue;
    if (promptIds.has(prompt.id)) return null;
    promptIds.add(prompt.id);
    const request = draftTarget(prompt, session, workspace);
    if (!request) continue;
    const [row] = promptRows([turn]);
    rows.push({ ...row, number: total });
    choices.set(turn.id, { request, prompt, number: total });
  }
  return { session, rows, total, full, choices, promptIds };
}

export function forkTicket(preview: SessionForkPreview | null | undefined) {
  return uuid(preview?.ticket) ? preview.ticket : null;
}

/** A ticket never replaces proof of the exact selected request and files.
 * Only the verified draft is kept while the user decides. */
export async function checkedFork(
  menu: ForkMenu, choice: ForkChoice, preview: SessionForkPreview,
): Promise<ReviewedFork | null> {
  const ticket = forkTicket(preview);
  if (!ticket || Object.keys(preview).length !== 3 || !Number.isSafeInteger(preview.copied_messages)) return null;
  const count = preview.copied_messages;
  if (count < 0 || count > 100_000) return null; // Host caps review at 100,000 parts.
  if (choice === menu.full) {
    return preview.prompt === null && count >= menu.total
      ? { ticket, choice, count, draft: '', pendingAttachments: [] } : null;
  }
  if (!choice.prompt || !preview.prompt || !choice.number || count < choice.number - 1 ||
      !Array.from(menu.choices.values()).includes(choice)) return null;
  const restored = await recoverRequest(choice.prompt, preview.prompt);
  return restored ? { ticket, choice, count, ...restored } : null;
}

/** Only fixed guidance from the local host can appear in a failed review. */
export function forkReviewError(reason: unknown, confirming = false) {
  switch (reason) {
    case 'This request cannot be reused as a draft.':
    case 'The chat or selection changed. Review the fork again.':
    case 'Finish the current action before forking this chat.':
    case 'This chat changed. Select the message again.':
      return reason;
    case 'this chat exceeds the interactive fork limit of 128 MiB or 100,000 parts':
      return 'This chat exceeds the review limit of 128 MiB or 100,000 parts.';
    case 'The fork was created. Open it from Sessions.':
      if (confirming) return reason;
  }
  return confirming ? 'Could not verify the new chat. Check Sessions before trying again.'
    : 'Could not prepare this fork. Check the chat and try again.';
}

/** A session-created event can reach the sidebar before the receipt. Verify
 * the new chat, its complete copied prefix and the exact source boundary. */
export function matchesFork(
  menu: ForkMenu, review: ReviewedFork, snapshot: WorkspaceSnapshot, displayMode = menu.session.mode,
): boolean {
  const source = menu.session;
  const row = snapshot?.session;
  const origin = row?.fork_origin;
  const request = review.choice.request;
  if (!row || !uuid(row.id) || row.id === source.id || row.parent_id !== null ||
      !Number.isSafeInteger(row.created_at) || row.model_id !== source.model_id ||
      snapshot.workspace_path !== request.workspace || snapshot.mode !== row.mode || snapshot.busy !== false ||
      !Array.isArray(snapshot.warnings) || snapshot.warnings.includes('The chat changed. Open it again.') ||
      snapshot.running_session_id === row.id || snapshot.running_session_ids?.includes(row.id) ||
      snapshot.steer_turn_id || ('stale' in snapshot && snapshot.stale !== false) ||
      !origin || origin.session_id !== source.id || origin.copied_messages !== review.count ||
      !Array.isArray(snapshot.sessions) || !Array.isArray(snapshot.messages) ||
      snapshot.messages.length !== review.count) return false;
  const matches = snapshot.sessions.filter(entry => entry?.id === row.id);
  const parents = snapshot.sessions.filter(entry => entry?.id === source.id);
  const parent = parents[0];
  // A live read-only mode wins. In Build the host preserves any narrower
  // mode saved by another window even if this display hasn't refreshed.
  if (parents.length !== 1 || parent.created_at !== source.created_at || parent.parent_id !== null ||
      parent.model_id !== source.model_id || !['build', 'plan', 'explore'].includes(row.mode) ||
      row.mode !== (displayMode === 'build' ? parent.mode : displayMode)) return false;
  const listed = matches[0];
  const copy = listed?.fork_origin;
  if (matches.length !== 1 || listed.created_at !== row.created_at || listed.parent_id !== null ||
      listed.model_id !== row.model_id || listed.mode !== row.mode || copy?.session_id !== source.id ||
      copy.copied_messages !== review.count || !copy.boundary || copy.boundary.type !== origin.boundary?.type ||
      (copy.boundary.type !== 'empty' && (origin.boundary.type === 'empty' ||
        copy.boundary.message_id !== origin.boundary.message_id))) return false;
  const ids = new Set<string>();
  for (const message of snapshot.messages) {
    if (message?.session_id !== row.id || !uuid(message.id) || menu.promptIds.has(message.id) ||
        ids.has(message.id)) return false;
    ids.add(message.id);
  }
  const boundary = origin.boundary;
  if (review.choice === menu.full) {
    return review.count === 0 ? boundary?.type === 'empty' :
      boundary?.type === 'through' && uuid(boundary.message_id) && !ids.has(boundary.message_id);
  }
  return boundary?.type === 'before' && boundary.message_id === request.message_id;
}
