// T66 Inbox layout — pure model for OpenCode's `TabLayout::Inbox` sidebar.
//
// The Inbox lists top-level threads from every visible project, sorted by what
// needs the user, into the OpenCode order used by this build:
//
//   Drafts → Needs attention → Working → Pinned → Recent → Archived
//
// Each session appears in **one** group only (the first one it qualifies for),
// so the sections are a strict priority partition of the visible sessions:
//
//  * Drafts          saved composer draft for a session (or the bare new-thread
//                    draft while no session is open), eight initially;
//  * Needs attention waiting on a permission/question (current board or the
//                    running turn) or, by default, unread. Muting hides the unread
//                    dot/mark, so muted threads only appear here while waiting;
//  * Working         one root per active family, in native run order, when
//                    not already placed in Drafts or Needs attention;
//  * Pinned          pinned, non-archived threads in pin order;
//  * Recent          every remaining non-archived thread, newest first (Show
//                    more reveals all; the group is never truncated here);
//  * Archived        archived threads (waiting archived threads stay in Needs
//                    attention first, like OpenCode); capped at 50.
//
// Children (subagent sessions) are excluded: the Inbox lists top-level
// threads only, mirroring the overview. Hidden and pending-deleted threads are
// excluded everywhere; the open hidden thread stays visible (T20/T31 rule)
// until it is switched away.
//
// The overview is the host's bounded `get_home_overview` list (≤200 recent
// top-level sessions across projects); the active workspace's full board list
// is merged first so its rows (including archived ones) are authoritative.
//
// Unseen navigation ("previous/next unread session"): the `unseen` list is the
// unread ∪ waiting sessions in their Inbox display order (draft-bearing and
// archived-waiting sessions included, even though Drafts/Needs dedupe hides
// them from the Needs section). `cycleUnseenId` wraps in both directions and
// returns the first (next) / last (previous) target when the current session is
// not itself unseen.
//
// No React/DOM/Tauri here so grouping, ordering, caps and cycling stay unit
// testable.

import type { HomeOverview, ProjectDto, SessionDto } from '../contract';
import { rootSessionIdFor } from './accessMode';
import { homeSessionToDto } from './home';
import { normalizeProjectPath } from './projects';
import type { ProjectNames } from './projectNames';
import { attachmentSummary, draftCountLabels, draftDetailsForSession, type DraftCounts, type SessionAttachments } from './draftPresentation';
import { sessionTitle } from './sessions';
import { sessionRoots } from './sessionTree';
import { workspaceBasename } from './view';
import type { InboxGroupKey } from './sidebarCollapse';

/** Recent shows this many rows before `Show more` (OpenCode `RECENT_LIMIT` is 10). */
export const INBOX_RECENT_LIMIT = 8;
/** Number of saved drafts in the initial preview. */
export const INBOX_DRAFT_LIMIT = 8;
/** Archived lists at most this many threads (OpenCode `ARCHIVED_LIMIT`). */
export const INBOX_ARCHIVED_LIMIT = 50;
/** Longest draft preview snippet shown on a Draft card. */
export const INBOX_DRAFT_SNIPPET_LENGTH = 72;

/** Which section a row is rendered under. */
export type InboxSectionId = 'drafts' | 'needs' | 'working' | 'pinned' | 'recent' | 'archived';

/** What a session is waiting on, when anything is observable. */
export type InboxWaitingKind = 'approval' | 'question';

/** A root session id that is currently waiting on the user. */
export interface InboxWaitingSignal {
  /** Root (top-level) session id; callers attribute subagent children to it. */
  sessionId: string;
  kind: InboxWaitingKind;
}

/** One raw waiting session id as reported by the permission/question queues. */
export interface InboxWaitingSource {
  /** Session that asked (`PendingQuestion.session_id` / `PermissionRequest.session_id`). */
  sessionId: string;
  kind: InboxWaitingKind;
  /** A verified run may belong to a hidden project. Null rejects a stale
   * request entirely, even when its ID now names a different visible chat. */
  verifiedRoot?: string | null;
}

/**
 * Attribute raw permission/question session ids to root Inbox threads.
 *
 *  * A subagent child (in the active board list) resolves to its root chat via
 *    the existing `rootSessionIdFor` parent walk.
 *  * In legacy single-turn snapshots an id outside the board belongs to the running
 *    turn's subtree. Concurrent snapshots require known ancestry or an exact running id.
 *  * Approval wins over a question when both target the same root (OpenCode's
 *    permission → form → busy precedence).
 *
 * A request tied to a live background view may identify its exact root
 * outside the board. Never replace that evidence with the legacy fallback.
 */
export function resolveInboxWaitingSignals(input: {
  /** Displayed board sessions (children included). */
  sessions: readonly Pick<SessionDto, 'id' | 'parent_id'>[];
  /** Legacy T56/T64 single running session id, or null when idle. */
  runningSessionId?: string | null;
  /** T70: every running session id (multiple concurrent turns). */
  runningSessionIds?: readonly string[];
  /** Raw waiting ids from the permission queue then the question queue. */
  sources: readonly InboxWaitingSource[];
}): InboxWaitingSignal[] {
  const runningIds =
    input.runningSessionIds !== undefined
      ? input.runningSessionIds
      : input.runningSessionId !== null && input.runningSessionId !== undefined
        ? [input.runningSessionId]
        : [];
  const known = new Set(input.sessions.map((session) => session.id));
  const kinds = new Map<string, InboxWaitingKind>();
  for (const source of input.sources) {
    if (source.verifiedRoot === null) continue;
    let root = source.verifiedRoot ?? rootSessionIdFor(input.sessions, source.sessionId);
    if (source.verifiedRoot === undefined && root === source.sessionId && !known.has(source.sessionId)) {
      // A T70 concurrent running root may live in another workspace and not be
      // in the displayed board. Attribute unknown waiting prompts to that
      // running session when its id matches, or to the single running id
      // (legacy); with several runs and an unknown child we keep the raw id.
      if (runningIds.includes(source.sessionId)) {
        root = source.sessionId;
      } else if (input.runningSessionIds === undefined && runningIds.length === 1) {
        root = runningIds[0] ?? source.sessionId;
      }
    }
    if (source.kind === 'approval' || !kinds.has(root)) kinds.set(root, source.kind);
  }
  return [...kinds.entries()].map(([sessionId, kind]) => ({ sessionId, kind }));
}

/** One top-level thread as the Inbox sees it. */
export interface InboxSessionRow {
  session: SessionDto;
  /** Normalized workspace path of the row's project. */
  workspacePath: string;
  /** Project display name (host name, else the path's basename). */
  projectName: string;
  updatedAt: number;
  /** T20 pin, before archiving (pinned archived threads are not pinned here). */
  pinned: boolean;
  archived: boolean;
  /** True when the unread dot shows: marked unread and not muted. */
  unread: boolean;
  muted: boolean;
  /** Non-null when the thread waits on a permission (approval) or question. */
  waiting: InboxWaitingKind | null;
  running: boolean;
  /** A visible descendant is busy but the primary has no turn of its own. */
  workerRunning?: boolean;
  /** Saved composer draft text (`''` when none). */
  draft: string;
  hasDraft: boolean;
}

/** One Drafts row: a session draft, or the bare new-thread draft. */
export interface InboxDraftRow {
  /** Draft storage key: `new` or `session:<id>`. */
  key: string;
  /** Session whose saved draft this is (`null` for the new-thread draft). */
  sessionId: string | null;
  session: SessionDto | null;
  /** First non-empty line, whitespace collapsed and capped. */
  snippet: string;
  draft: string;
  projectName: string;
  workspacePath: string;
  updatedAt: number | null;
  /** Flags copied from the session when the draft belongs to one. */
  unread: boolean;
  muted: boolean;
  waiting: InboxWaitingKind | null;
  running: boolean;
  workerRunning?: boolean;
  archived: boolean;
  /** T71: non-default selection labels for the new-thread draft (e.g. `Accept edits`). */
  flags?: readonly string[];
  /** Counts only, never attachment names or excerpts. */
  attachments?: { total: number; label: string };
}

export interface InboxModel {
  workspacePath: string;
  drafts: InboxDraftRow[];
  /** Older drafts remain eligible for navigation, even with the preview closed. */
  draftOverflow: InboxDraftRow[];
  draftsTotal: number;
  needs: InboxSessionRow[];
  working: InboxSessionRow[];
  pinned: InboxSessionRow[];
  /** All remaining non-archived threads, newest first (UI slices `INBOX_RECENT_LIMIT`). */
  recent: InboxSessionRow[];
  archived: InboxSessionRow[];
  /** Total archived threads before the `INBOX_ARCHIVED_LIMIT` cap. */
  archivedTotal: number;
  /** Unread ∪ waiting threads, in Inbox display order (deduped). */
  unseen: InboxSessionRow[];
  /** Number of visible top-level threads (all sections). */
  sessionCount: number;
  /** True when there is nothing to list: no sessions and no draft. */
  empty: boolean;
}

/** Inputs for `buildInboxModel` (App state in, Inbox rows out). */
export interface InboxInput {
  /** Active workspace's raw board sessions (children included; overlays applied here). */
  sessions: readonly SessionDto[];
  /** Cross-workspace overview (`get_home_overview`), or null. */
  overview: Pick<HomeOverview, 'projects' | 'sessions'> | null;
  /** Fallback project list for display names. */
  projects?: readonly ProjectDto[];
  projectNames?: ProjectNames;
  /** Active workspace path (rows from the board belong to it). */
  workspacePath: string;
  pinnedIds?: readonly string[];
  archivedIds?: readonly string[];
  unreadIds?: readonly string[];
  mutedIds?: readonly string[];
  hiddenIds?: readonly string[];
  pendingDeletedIds?: readonly string[];
  /** Root sessions waiting on a permission/question (T43/T60, current board/running turn). */
  waiting?: readonly InboxWaitingSignal[];
  /** Group by live requests only. The unread mark and navigation still apply. */
  needsAttentionOnly?: boolean;
  activeSessionId?: string | null;
  runningSessionId?: string | null;
  /** T70: every running session id (multiple concurrent Working rows). */
  runningSessionIds?: readonly string[];
  /** Local composer drafts keyed `session:<id>` / `new` (T18 store). */
  drafts?: Readonly<Record<string, string>>;
  sessionAttachments?: SessionAttachments;
  /** The bare new-thread draft, included only when no session is open. */
  newThreadDraft?: string | null;
  /**
   * T71: true when a new-thread draft was started by staged content or a
   * non-default agent/model/access choice even without text. The row then
   * uses the `New thread draft` fallback title. Defaults to "non-empty text".
   */
  newThreadStarted?: boolean;
  newThreadAttachments?: DraftCounts | null;
  /** T71: non-default selection labels shown on the new-thread draft card. */
  newThreadFlags?: readonly string[];
}

/** Newest first: `updated_at` desc, `created_at` desc, id. */
function compareNewestFirst(left: InboxSessionRow, right: InboxSessionRow): number {
  if (right.updatedAt !== left.updatedAt) return right.updatedAt - left.updatedAt;
  if (right.session.created_at !== left.session.created_at) {
    return right.session.created_at - left.session.created_at;
  }
  return left.session.id.localeCompare(right.session.id);
}

/** Only the current board contains an authoritative worker tree. Never join
 * a partial worker path to a top-level chat found in another project. */
function visibleRoots(
  input: InboxInput,
  workspace: string,
  hidden: ReadonlySet<string>,
  archived: ReadonlySet<string>,
  pending: ReadonlySet<string>,
) {
  if (!workspace) return new Map<string, string | null>();
  const local = new Map<string, SessionDto>();
  const blocked = new Set<string>();
  for (const session of input.sessions) {
    const { id, created_at } = session;
    if (typeof id !== 'string' || !id || id.trim() !== id || /[\u0000-\u001f\u007f]/.test(id) ||
        local.has(id) || hidden.has(id) || archived.has(id) || pending.has(id) ||
        !Number.isSafeInteger(created_at) || created_at < 0 ||
        ('workspace_path' in session && (typeof session.workspace_path !== 'string' ||
          normalizeProjectPath(session.workspace_path) !== workspace))) {
      blocked.add(id);
    }
    local.set(id, session);
  }
  for (const home of input.overview?.sessions ?? []) {
    const row = local.get(home.id);
    if (row && (row.parent_id !== null || home.parent_id !== null || row.created_at !== home.created_at ||
        normalizeProjectPath(home.workspace_path) !== workspace)) blocked.add(home.id);
  }
  for (const id of blocked) local.delete(id);
  return sessionRoots([...local.values()]);
}

/**
 * One-line preview snippet for a draft: the first non-empty line with runs of
 * whitespace collapsed, capped at `INBOX_DRAFT_SNIPPET_LENGTH` with an ellipsis.
 */
export function inboxDraftSnippet(text: string, maxLength = INBOX_DRAFT_SNIPPET_LENGTH): string {
  if (typeof text !== 'string') return '';
  const limit = Math.max(1, Math.trunc(Number.isFinite(maxLength) ? maxLength : INBOX_DRAFT_SNIPPET_LENGTH));
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  let line = '';
  for (const candidate of lines) {
    const cleaned = candidate.replace(/\s+/g, ' ').trim();
    if (cleaned.length > 0) {
      line = cleaned;
      break;
    }
  }
  if (line.length === 0) return '';
  if (line.length <= limit) return line;
  return `${line.slice(0, limit - 1).trimEnd()}…`;
}

/** Project name lookup: host-provided name, else the normalized path's basename. */
function projectNameMap(
  projects: readonly ProjectDto[] | undefined,
  overviewProjects: readonly ProjectDto[] | undefined,
): Map<string, string> {
  const names = new Map<string, string>();
  const add = (project: ProjectDto) => {
    const path = normalizeProjectPath(project.path);
    if (path.length === 0) return;
    const name = typeof project.name === 'string' ? project.name.trim() : '';
    if (name.length > 0) names.set(path, name);
  };
  for (const project of projects ?? []) add(project);
  for (const project of overviewProjects ?? []) {
    const path = normalizeProjectPath(project.path);
    if (!names.has(path)) add(project);
  }
  return names;
}

/**
 * Build the Inbox partition for one snapshot of App state. Pure: no sorting of
 * the input arrays, no mutation, deterministic tie-breaks.
 */
export function buildInboxModel(input: InboxInput): InboxModel {
  const workspacePath = normalizeProjectPath(input.workspacePath);
  const archivedIds = new Set(input.archivedIds ?? []);
  const unreadIds = new Set(input.unreadIds ?? []);
  const mutedIds = new Set(input.mutedIds ?? []);
  const hiddenIds = new Set(input.hiddenIds ?? []);
  const pendingDeletedIds = new Set(input.pendingDeletedIds ?? []);
  const pinnedIds = input.pinnedIds ?? [];
  const pinnedOrder = new Map(pinnedIds.map((id, index) => [id, index]));
  const activeSessionId = input.activeSessionId ?? null;
  const runningSessionId = input.runningSessionId ?? null;
  const runningIds = new Set(
    input.runningSessionIds ?? (runningSessionId !== null ? [runningSessionId] : []),
  );
  const draftMap = input.drafts ?? {};
  const names = projectNameMap(input.projects, input.overview?.projects);
  const projectName = (path: string) => path.length
    ? input.projectNames?.get(path) ?? names.get(path) ?? workspaceBasename(path) : 'No workspace';

  // 1) Merge the active board (authoritative, first) with the bounded overview.
  //    Children are excluded: the Inbox lists top-level threads only.
  const merged = new Map<string, { session: SessionDto; workspacePath: string }>();
  const attachments = new Map<string, NonNullable<InboxDraftRow['attachments']>>();
  const workers = new Set<string>();
  for (const session of input.sessions) {
    if (session.parent_id !== null) {
      if (runningIds.has(session.id)) workers.add(session.id);
      continue;
    }
    if (merged.has(session.id)) attachments.delete(session.id);
    else if (input.sessionAttachments && !archivedIds.has(session.id) && !hiddenIds.has(session.id)) {
      const detail = draftDetailsForSession(input.sessionAttachments, workspacePath, session);
      if (detail) attachments.set(session.id, detail);
    }
    merged.set(session.id, { session, workspacePath });
  }
  for (const home of input.overview?.sessions ?? []) {
    if (home.parent_id !== null) continue;
    if (merged.has(home.id)) continue;
    merged.set(home.id, {
      session: homeSessionToDto(home),
      workspacePath: normalizeProjectPath(home.workspace_path),
    });
  }

  // The host supplies oldest live runs first, with pending starts last.
  // Set insertion order keeps a family at its earliest still-active run.
  // Preserve direct activity separately for session-scoped actions.
  const roots = workers.size ? visibleRoots(input, workspacePath, hiddenIds, archivedIds, pendingDeletedIds) : null;
  const activeFamilies = new Set<string>();
  for (const id of runningIds) {
    const root = workers.has(id) ? roots?.get(id) : id;
    if (root) activeFamilies.add(root);
  }

  // 2) Apply the local overlay, dropping hidden / pending-deleted threads. The
  //    open hidden thread stays visible so it never vanishes under the user.
  const waitingBySession = new Map<string, InboxWaitingKind>();
  for (const signal of input.waiting ?? []) {
    // Permission/approval wins over a question when both target one root.
    if (signal.kind === 'approval' || !waitingBySession.has(signal.sessionId)) {
      waitingBySession.set(signal.sessionId, signal.kind);
    }
  }

  const rows = new Map<string, InboxSessionRow>();
  for (const [id, entry] of merged) {
    if (pendingDeletedIds.has(id)) continue;
    if (hiddenIds.has(id) && id !== activeSessionId) continue;
    const archived = archivedIds.has(id);
    const muted = mutedIds.has(id);
    const draft = typeof draftMap[`session:${id}`] === 'string' ? draftMap[`session:${id}`] : '';
    rows.set(id, {
      session: entry.session,
      workspacePath: entry.workspacePath,
      projectName: projectName(entry.workspacePath),
      updatedAt: Number.isFinite(entry.session.updated_at) ? entry.session.updated_at : 0,
      pinned: !archived && pinnedOrder.has(id),
      archived,
      unread: unreadIds.has(id) && !muted,
      muted,
      waiting: waitingBySession.get(id) ?? null,
      running: runningIds.has(id) && !workers.has(id),
      workerRunning: activeFamilies.has(id) && !runningIds.has(id),
      draft,
      hasDraft: draft.trim().length > 0 || attachments.has(id),
    });
  }

  // 3) Drafts (highest priority): non-empty saved drafts whose session is
  //    visible, plus the started new-thread draft (T71: text, staged content or
  //    a non-default agent/model/access choice — even with no text).
  const allDrafts: InboxDraftRow[] = [];
  const newThreadDraft = typeof input.newThreadDraft === 'string' ? input.newThreadDraft : '';
  const counts = draftCountLabels(input.newThreadAttachments);
  const newThreadStarted = input.newThreadStarted === true || newThreadDraft.trim().length > 0 || counts.length > 0;
  if (newThreadStarted) {
    const snippet = inboxDraftSnippet(newThreadDraft);
    const flags = [...new Set(input.newThreadFlags)].filter(
      (flag) => typeof flag === 'string' && flag.trim().length > 0 && !counts.includes(flag),
    );
    allDrafts.push({
      key: 'new',
      sessionId: null,
      session: null,
      snippet: snippet.length > 0 ? snippet : 'New thread draft',
      draft: newThreadDraft,
      ...(counts.length && { attachments: attachmentSummary(input.newThreadAttachments) }),
      ...(flags.length > 0 ? { flags } : null),
      projectName: projectName(workspacePath),
      workspacePath,
      updatedAt: null,
      unread: false,
      muted: false,
      waiting: null,
      running: false,
      archived: false,
    });
  }
  for (const [id, row] of rows) {
    if (!row.hasDraft) continue;
    const snippet = inboxDraftSnippet(row.draft);
    allDrafts.push({
      key: `session:${id}`,
      sessionId: id,
      session: row.session,
      snippet: snippet || sessionTitle(row.session),
      draft: row.draft,
      ...(attachments.has(id) && { attachments: attachments.get(id) }),
      projectName: row.projectName,
      workspacePath: row.workspacePath,
      updatedAt: row.updatedAt,
      unread: row.unread,
      muted: row.muted,
      waiting: row.waiting,
      running: row.running,
      workerRunning: row.workerRunning,
      archived: row.archived,
    });
  }
  allDrafts.sort((left, right) => {
    // The bare new-thread draft leads; session drafts follow newest first.
    if ((left.sessionId === null) !== (right.sessionId === null)) {
      return left.sessionId === null ? -1 : 1;
    }
    if (left.sessionId === null || right.sessionId === null) return 0;
    if ((right.updatedAt ?? 0) !== (left.updatedAt ?? 0)) {
      return (right.updatedAt ?? 0) - (left.updatedAt ?? 0);
    }
    return left.key.localeCompare(right.key);
  });
  const draftedIds = new Set(
    allDrafts.map((draft) => draft.sessionId).filter((id): id is string => id !== null),
  );

  const remaining = [...rows.values()].filter((row) => !draftedIds.has(row.session.id));
  const newest = (list: InboxSessionRow[], compare: (a: InboxSessionRow, b: InboxSessionRow) => number) =>
    [...list].sort(compare);

  // 4) Needs attention: waiting (approval/question) first, longest-waiting
  //    first (updated_at is the only timestamp available for a request), then
  //    optionally unread newest first. Unread archived threads stay in Archived; waiting
  //    archived ones surface here like OpenCode.
  const needs = newest(
    remaining.filter((row) => row.waiting !== null ||
      (input.needsAttentionOnly !== true && row.unread && !row.archived)),
    (a, b) => {
      const waiting = Number(b.waiting !== null) - Number(a.waiting !== null);
      if (waiting !== 0) return waiting;
      if (a.waiting !== null && b.waiting !== null) {
        return (
          a.updatedAt - b.updatedAt ||
          a.session.created_at - b.session.created_at ||
          a.session.id.localeCompare(b.session.id)
        );
      }
      return compareNewestFirst(a, b);
    },
  );
  const placed = new Set(needs.map((row) => row.session.id));

  // 5) Working: edits to a title or updated_at cannot reorder active runs.
  const working: InboxSessionRow[] = [];
  for (const id of activeFamilies) {
    const row = rows.get(id);
    if (!row || row.archived || placed.has(id) || draftedIds.has(id)) continue;
    working.push(row);
    placed.add(id);
  }

  // 6) Pinned: pin order (T20), non-archived and not already shown above.
  const pinned = newest(
    remaining.filter(
      (row) => !placed.has(row.session.id) && row.pinned && !row.archived,
    ),
    (a, b) => {
      const order =
        (pinnedOrder.get(a.session.id) ?? Number.MAX_SAFE_INTEGER) -
        (pinnedOrder.get(b.session.id) ?? Number.MAX_SAFE_INTEGER);
      return order !== 0 ? order : compareNewestFirst(a, b);
    },
  );
  for (const row of pinned) placed.add(row.session.id);

  // 7) Recent: every remaining non-archived thread, newest first.
  const recent = newest(
    remaining.filter((row) => !placed.has(row.session.id) && !row.archived),
    compareNewestFirst,
  );
  for (const row of recent) placed.add(row.session.id);

  // 8) Archived: everything archived left over (waiting archived rows went to
  //    Needs attention above), newest first, capped at 50.
  const allArchived = newest(
    remaining.filter((row) => !placed.has(row.session.id) && row.archived),
    compareNewestFirst,
  );
  const archived = allArchived.slice(0, INBOX_ARCHIVED_LIMIT);

  // 9) Unseen navigation order: drafts → needs → working → pinned → recent →
  //    archived, every row that is unread or waiting (deduped, so at most one
  //    entry per session). Draft-bearing unread/waiting sessions lead.
  const unseen: InboxSessionRow[] = [];
  const seenUnseen = new Set<string>();
  const addUnseen = (row: InboxSessionRow | undefined) => {
    if (row === undefined) return;
    if (!row.unread && row.waiting === null) return;
    if (seenUnseen.has(row.session.id)) return;
    seenUnseen.add(row.session.id);
    unseen.push(row);
  };
  for (const draft of allDrafts) {
    if (draft.sessionId !== null) addUnseen(rows.get(draft.sessionId));
  }
  for (const list of [needs, working, pinned, recent, archived]) {
    for (const row of list) addUnseen(row);
  }

  return {
    workspacePath,
    drafts: allDrafts.slice(0, INBOX_DRAFT_LIMIT),
    draftOverflow: allDrafts.slice(INBOX_DRAFT_LIMIT),
    draftsTotal: allDrafts.length,
    needs,
    working,
    pinned,
    recent,
    archived,
    archivedTotal: allArchived.length,
    unseen,
    sessionCount: rows.size,
    empty: rows.size === 0 && allDrafts.length === 0,
  };
}

/** Total number of rows the Inbox currently shows (for the empty/loading copy). */
export function inboxRowCount(model: InboxModel): number {
  return (
    model.drafts.length +
    model.needs.length +
    model.working.length +
    model.pinned.length +
    model.recent.length +
    model.archived.length
  );
}

/** True when no visible thread needs the user or is running (the caught-up hint). */
export function inboxIsCaughtUp(model: InboxModel): boolean {
  return model.drafts.length === 0 && model.needs.length === 0 && model.working.length === 0 &&
    !model.unseen.some(row => !row.archived);
}

export type UnseenDirection = 'previous' | 'next';

/**
 * The next unseen session id from `currentId`, wrapping around the list.
 *
 *  * No unseen sessions → `null` (the caller shows `No unseen sessions.`).
 *  * The current session is not unseen → the first unseen for `next`, the last
 *    for `previous` (so the shortcut always reaches the list from anywhere).
 *  * Otherwise step one place, wrapping at either end. With a single unseen
 *    session that is the current one, that session is returned (opening it
 *    again clears its unread mark through the existing T20 path).
 */
export function cycleUnseenId(
  ids: readonly string[],
  currentId: string | null,
  direction: UnseenDirection,
): string | null {
  if (ids.length === 0) return null;
  const index = currentId === null ? -1 : ids.indexOf(currentId);
  if (index < 0) return direction === 'previous' ? ids[ids.length - 1] ?? null : ids[0] ?? null;
  const step = direction === 'previous' ? -1 : 1;
  return ids[(index + step + ids.length) % ids.length] ?? null;
}

/** Convenience wrapper for callers that only need the unseen ids. */
export function unseenIdsOf(model: InboxModel): string[] {
  return model.unseen.map((row) => row.session.id);
}

/**
 * T71: the Inbox section a session currently appears in (or `null` when it is
 * not listed). Used to auto-reveal a collapsed group when navigation opens a
 * session inside it. Drafts win because a drafted session moves out of its
 * status group into Drafts.
 */
export function inboxGroupForSession(model: InboxModel, sessionId: string): InboxGroupKey | null {
  if (sessionId.length === 0) return null;
  if (model.drafts.some((draft) => draft.sessionId === sessionId) ||
      model.draftOverflow.some((draft) => draft.sessionId === sessionId)) return 'drafts';
  const has = (rows: readonly InboxSessionRow[]) =>
    rows.some((row) => row.session.id === sessionId);
  if (has(model.needs)) return 'needs';
  if (has(model.working)) return 'working';
  if (has(model.pinned)) return 'pinned';
  if (has(model.recent)) return 'recent';
  if (has(model.archived)) return 'archived';
  return null;
}
