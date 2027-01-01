// T66 Inbox sidebar list — OpenCode `TabLayout::Inbox`.
//
// Renders the pure `buildInboxModel` partition in the sidebar's scrolling
// session area: Drafts → Needs attention → Working → Pinned → Recent →
// Archived. Rows carry the project line, age, unread/muted/running/waiting
// markers and the same hover ⋯ menu / right-click menu as the rail
// (`onOpenSessionMenu`; the App handles cross-project targets through the
// existing T62 SessionMenu path). Archived rows carry their displayed
// owner through native review. Other rows use normal sidebar selection.
//
// Drafts are local (T18): session drafts open their session with the saved text
// restored; T71 adds a started ephemeral new-thread draft row (text, staged
// content or non-default agent/model/access choice) that reopens the draft.
// Recent shows `INBOX_RECENT_LIMIT` rows until Show more. T71 groups are a
// remembered collapsible tree: every section header is a real toggle (state
// persisted by the parent Sidebar), Archived starts collapsed and peeks the
// open archived thread so it never disappears, and navigation auto-reveals the
// group holding the opened session.
import { ChevronDown, ChevronRight, FileText, Loader2, MessageSquare, MoreHorizontal, Paperclip, Pin, BellOff } from 'lucide-react';
import { useLayoutEffect, useRef, useState } from 'react';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { formatRelativeTime } from '../lib/format';
import {
  INBOX_RECENT_LIMIT,
  inboxIsCaughtUp,
  type InboxDraftRow,
  type InboxModel,
  type InboxSessionRow,
} from '../lib/inbox';
import { sessionTitle } from '../lib/sessions';
import { middleClose, type DismissRow } from '../lib/sessionTabs';
import type { AppView } from '../lib/view';
import { pointFromElement } from '../lib/fieldEdit';
import type { InboxGroupKey } from '../lib/sidebarCollapse';
import { SESSION_MENU_ID } from './SessionMenu';

export interface InboxDestination {
  sessionId: string;
  workspace: string;
  createdAt: number;
  current: () => boolean;
}

export type InboxArchive = InboxDestination;

export interface InboxListProps {
  model: InboxModel;
  compactDrafts?: boolean;
  view: AppView;
  ready: boolean;
  locked: boolean;
  /** A session open is in flight (`pendingSessionId !== null`). */
  pending: boolean;
  activeSessionId: string | null;
  pendingSessionId: string | null;
  sessionMenuId: string | null;
  /** T78: running sessions with a targeted Stop in flight (shows Stopping…). */
  stoppingSessionIds?: readonly string[];
  /** Overview loading with at least one row already on screen. */
  overviewLoading: boolean;
  overviewError: string | null;
  overviewTruncated: boolean;
  onSelectSession: (sessionId: string) => void;
  onOpenInboxArchive?: (archive: InboxArchive) => void;
  onOpenInboxProject?: (target: InboxDestination) => void;
  onOpenNewThreadDraft: () => void;
  onDismissRow?: DismissRow;
  onOpenSessionMenu: (sessionId: string, anchor: HTMLElement, point?: ContextMenuPoint) => void;
  onRetryOverview?: () => void;
  /** T71: persisted Inbox group ids currently collapsed (parent-owned). */
  collapsedGroups: readonly string[];
  /** T71: toggle one Inbox group's collapsed state (parent persists it). */
  onToggleGroup: (id: InboxGroupKey) => void;
}

function sessionOwner({ workspacePath, session }: InboxSessionRow) {
  return JSON.stringify([workspacePath, session.id, session.created_at, session.parent_id]);
}

function waitingLabel(kind: InboxSessionRow['waiting']): string {
  if (kind === 'approval') return 'Approval';
  if (kind === 'question') return 'Question';
  return '';
}

export function InboxList({
  model,
  compactDrafts,
  view,
  ready,
  locked,
  pending,
  activeSessionId,
  pendingSessionId,
  sessionMenuId,
  stoppingSessionIds = [],
  overviewLoading,
  overviewError,
  overviewTruncated,
  onSelectSession,
  onOpenInboxArchive,
  onOpenInboxProject,
  onOpenNewThreadDraft,
  onDismissRow,
  onOpenSessionMenu,
  onRetryOverview,
  collapsedGroups,
  onToggleGroup,
}: InboxListProps) {
  const [recentExpanded, setRecentExpanded] = useState(false);
  const [expandedDraftWorkspace, setExpandedDraftWorkspace] = useState<string | null>(null);
  const draftsExpanded = model.draftOverflow.length > 0 && expandedDraftWorkspace === model.workspacePath;
  // Keep an older draft opened by unseen navigation visible within the eight-row preview.
  const draftPeek = !draftsExpanded && view === 'workbench' && activeSessionId !== null
    ? model.draftOverflow.find((draft) => draft.sessionId === activeSessionId)
    : undefined;
  const draftRows = draftsExpanded ? model.drafts.concat(model.draftOverflow)
    : draftPeek ? [...model.drafts.slice(0, -1), draftPeek] : model.drafts;
  const draftToggle = useRef<HTMLButtonElement>(null);
  const revealDraft = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (!draftsExpanded && expandedDraftWorkspace !== null) setExpandedDraftWorkspace(null);
    const index = revealDraft.current;
    revealDraft.current = null;
    if (index === null || !draftToggle.current) return;
    if (draftsExpanded) {
      // Newly added rows precede the toggle, so Tab would otherwise skip every one.
      draftToggle.current.parentElement?.querySelectorAll<HTMLButtonElement>('.inbox-row-draft')[index]?.focus();
    } else {
      draftToggle.current.scrollIntoView?.({ block: 'nearest' });
    }
  }, [draftsExpanded, expandedDraftWorkspace]);
  const archivedExpanded = !collapsedGroups.includes('archived');
  const disabled = !ready || pending || locked;
  // A keyboard jump can clear an unread marker and move an older chat to
  // Recent. Keep the active chat in the preview without changing its order.
  const recentPeek = !recentExpanded && view === 'workbench' && activeSessionId !== null
    ? model.recent.find((row, index) => index >= INBOX_RECENT_LIMIT &&
        row.workspacePath === model.workspacePath && row.session.id === activeSessionId)
    : undefined;
  const recentRows = recentExpanded ? model.recent : recentPeek
    ? [...model.recent.slice(0, INBOX_RECENT_LIMIT - 1), recentPeek]
    : model.recent.slice(0, INBOX_RECENT_LIMIT);
  const recentHidden = model.recent.length - recentRows.length;
  // Space activates on keyup. A refreshed overview must not redirect focus
  // to a replacement chat that appeared while the key was held.
  function recentTarget(button: HTMLButtonElement) {
    // A peek replaces the last preview row, exposing it on expansion.
    const index = INBOX_RECENT_LIMIT - (recentPeek ? 1 : 0);
    const firstHidden = model.recent[index];
    const owner = !recentExpanded && firstHidden ? sessionOwner(firstHidden) : null;
    return { button, workspace: model.workspacePath, index, owner };
  }
  const recentPress = useRef<ReturnType<typeof recentTarget> | null>(null);
  const revealRecent = useRef<ReturnType<typeof recentTarget> | null>(null);
  useLayoutEffect(() => {
    const request = revealRecent.current;
    revealRecent.current = null;
    if (!request || request.workspace !== model.workspacePath) return;
    const { button, index, owner } = request;
    if (document.activeElement !== button || !button.isConnected ||
        button.closest('[inert], [hidden], [aria-hidden="true"]')) return;
    if (recentExpanded && owner && !disabled && sessionMenuId === null) {
      const row = button.parentElement?.querySelectorAll<HTMLButtonElement>('.inbox-row')[index];
      if (row && !row.disabled && row.parentElement?.dataset.sessionOwner === owner) {
        row.focus({ preventScroll: true });
        row.scrollIntoView?.({ block: 'nearest' });
        return;
      }
    }
    button.scrollIntoView?.({ block: 'nearest' });
  }, [recentExpanded, disabled, model.workspacePath, sessionMenuId]);
  const stoppingIdSet = new Set(stoppingSessionIds);
  // Collapsed Archived peeks the open archived thread (OpenCode #67280), so
  // opening an archived row never makes it vanish from the list.
  const archivedPeek =
    !archivedExpanded && view === 'workbench' && activeSessionId !== null
      ? model.archived.filter((row) => row.session.id === activeSessionId)
      : [];
  const archivedRows = archivedExpanded ? model.archived : archivedPeek;
  const isCollapsed = (id: InboxGroupKey) => collapsedGroups.includes(id);

  function select(id: string, row: InboxSessionRow | InboxDraftRow, button: HTMLButtonElement) {
    const open = row.archived ? onOpenInboxArchive
      : row.workspacePath !== model.workspacePath ? onOpenInboxProject : undefined;
    if (!open) {
      onSelectSession(id);
      return;
    }
    const { session, workspacePath: workspace } = row;
    if (!session || session.id !== id || session.parent_id !== null) return;
    // The wrapper key includes identity and archive status. Removing or
    // replacing the row while reviewing it invalidates the original press.
    const current = () => button.isConnected && !button.closest('[hidden],[inert],[aria-hidden="true"]') &&
      button.dataset.sessionId === id && button.dataset.projectPath === workspace &&
      (button.dataset.archived === 'true') === row.archived;
    if (current()) open({ sessionId: id, workspace, createdAt: session.created_at, current });
  }

  function renderSessionRow(row: InboxSessionRow, section: 'needs' | 'working' | 'pinned' | 'recent' | 'archived') {
    const session = row.session;
    const owner = sessionOwner(row);
    const active = view === 'workbench' && session.id === activeSessionId;
    const loading = session.id === pendingSessionId;
    const menuOpen = sessionMenuId === session.id;
    const stopping = row.running && stoppingIdSet.has(session.id);
    const title = sessionTitle(session);
    const age = formatRelativeTime(session.updated_at);
    const waiting = waitingLabel(row.waiting);
    const flags = [
      row.pinned ? 'Pinned' : '',
      row.unread ? 'Unread' : '',
      row.muted ? 'Muted' : '',
      row.workerRunning ? 'Worker running' : row.running ? (stopping ? 'Stopping…' : 'Running') : '',
      waiting ? `Waiting on ${waiting.toLowerCase()}` : '',
      row.archived ? 'Archived' : '',
    ].filter((flag) => flag.length > 0);
    const tooltip = `${title}${flags.length > 0 ? ` · ${flags.join(' · ')}` : ''} — ${
      loading ? 'Opening…' : `${row.projectName} · ${age}`
    }`;
    return (
      <div
        key={row.archived ? 'archive:' + owner : owner}
        data-session-owner={owner}
        className={`session-row-wrap inbox-row-wrap${menuOpen ? ' is-menu-open' : ''}`}
        data-session-id={session.id}
        data-project-path={row.workspacePath}
        data-inbox-section={section}
        onContextMenu={(event) => {
          event.preventDefault();
          event.stopPropagation();
          const rowButton =
            event.currentTarget.querySelector<HTMLElement>('.inbox-row') ?? event.currentTarget;
          onOpenSessionMenu(session.id, rowButton, {
            x: event.clientX,
            y: event.clientY,
          });
        }}
      >
        <button
          type="button"
          className={`nav-item inbox-row${active ? ' is-active' : ''}${
            loading ? ' is-loading' : ''
          }${row.unread ? ' is-unread' : ''}${row.muted ? ' is-muted' : ''}${
            row.running ? ' is-running' : ''
          }${stopping ? ' is-stopping' : ''}${
            row.waiting !== null ? ' is-waiting' : ''
          }${row.archived ? ' is-archived' : ''}`}
          aria-current={active ? 'true' : undefined}
          data-session-id={session.id}
          data-project-path={row.workspacePath}
          data-inbox-section={section}
          data-testid={`inbox-row-${session.id}`}
          data-unread={row.unread ? 'true' : undefined}
          data-muted={row.muted ? 'true' : undefined}
          data-running={row.running ? 'true' : undefined}
          data-worker-running={row.workerRunning || undefined}
          data-stopping={stopping ? 'true' : undefined}
          data-waiting={row.waiting ?? undefined}
          data-pinned={row.pinned ? 'true' : undefined}
          data-archived={row.archived ? 'true' : undefined}
          title={tooltip}
          disabled={disabled}
          {...middleClose(owner, !onDismissRow || disabled || row.archived || session.parent_id ? undefined :
            () => onDismissRow({ id: session.id, workspace: row.workspacePath, createdAt: session.created_at }))}
          onClick={(event) => select(session.id, row, event.currentTarget)}
          onKeyDown={(event) => {
            if ((section === 'recent' || row.archived) && event.key === 'Enter' && event.repeat) event.preventDefault();
            if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
              event.preventDefault();
              event.stopPropagation();
              onOpenSessionMenu(session.id, event.currentTarget, pointFromElement(event.currentTarget));
            }
          }}
        >
          <span className="inbox-row-icon" aria-hidden="true">
            {loading ? (
              <Loader2 size={14} className="spin" />
            ) : row.archived ? (
              <FileText size={14} />
            ) : (
              <MessageSquare size={14} />
            )}
          </span>
          <span className="inbox-row-body">
            <span className="inbox-row-title-line">
              {row.unread && (
                <span
                  className="inbox-row-unread-dot"
                  data-testid={`inbox-unread-dot-${session.id}`}
                  aria-hidden="true"
                />
              )}
              <span className="inbox-row-title">{title}</span>
              {row.pinned && (
                <span className="inbox-row-pin" aria-hidden="true" title="Pinned">
                  <Pin size={11} strokeWidth={1.8} />
                </span>
              )}
              {row.muted && (
                <span
                  className="inbox-row-muted"
                  data-testid={`inbox-muted-icon-${session.id}`}
                  aria-hidden="true"
                  title="Muted"
                >
                  <BellOff size={11} strokeWidth={1.8} />
                </span>
              )}
              {(row.running || row.workerRunning) && (
                <span
                  className={`inbox-row-running${stopping ? ' is-stopping' : ''}`}
                  data-testid={`inbox-running-${session.id}`}
                  data-stopping={stopping ? 'true' : undefined}
                  title={row.workerRunning ? 'Worker running' : stopping ? 'Stopping…' : 'Turn running'}
                >
                  <Loader2 size={11} className="spin" aria-hidden="true" />
                  <span className="sr-only">{row.workerRunning ? 'Worker running' : stopping ? 'Stopping…' : 'Running'}</span>
                </span>
              )}
            </span>
            <span className="inbox-row-meta">
              <span className="inbox-row-project">{row.projectName}</span>
              {stopping && (
                <span
                  className="inbox-row-status inbox-row-status-stopping"
                  data-testid={`inbox-stopping-${session.id}`}
                >
                  Stopping…
                </span>
              )}
              {waiting.length > 0 && (
                <span
                  className={`inbox-row-status inbox-row-status-waiting${
                    row.waiting === 'approval' ? ' is-approval' : ' is-question'
                  }`}
                  data-testid={`inbox-waiting-${session.id}`}
                >
                  {waiting}
                </span>
              )}
              <span className="inbox-row-age">{age}</span>
            </span>
          </span>
        </button>
        <button
          type="button"
          className="icon-button session-row-actions inbox-row-actions"
          aria-label={`Session actions for ${title}`}
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          aria-controls={menuOpen ? SESSION_MENU_ID : undefined}
          title="Session actions"
          disabled={disabled}
          onClick={(event) => {
            event.stopPropagation();
            onOpenSessionMenu(session.id, event.currentTarget);
          }}
        >
          <MoreHorizontal size={14} aria-hidden="true" />
        </button>
      </div>
    );
  }

  function renderDraftRow(draft: InboxDraftRow) {
    const owner = draft.session ? JSON.stringify([
      draft.workspacePath, draft.session.id, draft.session.created_at, draft.session.parent_id,
    ]) : undefined;
    const sessionId = draft.sessionId;
    const loading = sessionId !== null && sessionId === pendingSessionId;
    const active =
      sessionId !== null
        ? view === 'workbench' && sessionId === activeSessionId
        : view === 'workbench' && activeSessionId === null;
    const menuOpen = sessionId !== null && sessionMenuId === sessionId;
    const chat = draft.session;
    const closeDraft = !onDismissRow || disabled || draft.archived ? undefined :
      chat && chat.id === sessionId && chat.parent_id === null
        ? () => onDismissRow({ id: chat.id, workspace: draft.workspacePath, createdAt: chat.created_at })
        : active && sessionId === null && !chat
          ? () => onDismissRow({ id: null, workspace: draft.workspacePath }) : undefined;
    const waiting = waitingLabel(draft.waiting);
    const age = draft.updatedAt !== null ? formatRelativeTime(draft.updatedAt) : '';
    const flags = draft.flags?.join(' · ');
    const attachments = draft.attachments?.label;
    const details = [draft.snippet, attachments, flags].filter(Boolean).join(' · ');
    const tooltip =
      sessionId === null
        ? `${details} — Draft in ${draft.projectName}`
        : `${details} — Draft · ${draft.projectName}${age.length > 0 ? ` · ${age}` : ''}`;
    const meta = (
      <>
        <span className="inbox-row-project">{draft.projectName}</span>
        {(attachments || flags) && (
          <span className={!flags && compactDrafts ? 'sr-only' : 'inbox-row-choice'}>
            {attachments && <span className={compactDrafts && flags ? 'sr-only' : undefined}>
              {attachments}{flags && ' · '}
            </span>}
            {flags && <span data-testid="inbox-draft-flags">{flags}</span>}
          </span>
        )}
        {waiting.length > 0 && (
          <span
            className={`inbox-row-status inbox-row-status-waiting${
              draft.waiting === 'approval' ? ' is-approval' : ' is-question'
            }`}
            data-testid={`inbox-draft-waiting-${sessionId ?? 'new'}`}
          >
            {waiting}
          </span>
        )}
        {(draft.running || draft.workerRunning) && (
          <span className="inbox-row-status inbox-row-status-working">
            {draft.workerRunning ? 'Worker running' : 'Working'}
          </span>
        )}
        <span className="inbox-row-draft-tag">Draft</span>
        {age.length > 0 && <span className="inbox-row-age">{age}</span>}
      </>
    );
    const icon = loading ? (
      <Loader2 size={14} className="spin" />
    ) : (
      <FileText size={14} />
    );
    return (
      <div
        key={draft.archived ? 'archive:' + (owner ?? draft.key) : owner ?? draft.key}
        data-session-owner={owner}
        className={`session-row-wrap inbox-row-wrap${menuOpen ? ' is-menu-open' : ''}`}
        data-session-id={sessionId ?? undefined}
        data-draft-key={draft.key}
        data-project-path={draft.workspacePath}
        data-inbox-section="drafts"
        onContextMenu={
          sessionId === null
            ? undefined
            : (event) => {
                event.preventDefault();
                event.stopPropagation();
                const rowButton =
                  event.currentTarget.querySelector<HTMLElement>('.inbox-row') ??
                  event.currentTarget;
                onOpenSessionMenu(sessionId, rowButton, {
                  x: event.clientX,
                  y: event.clientY,
                });
              }
        }
      >
        <button
          type="button"
          className={`nav-item inbox-row inbox-row-draft${active ? ' is-active' : ''}${
            loading ? ' is-loading' : ''
          }${draft.unread ? ' is-unread' : ''}${draft.muted ? ' is-muted' : ''}${
            draft.running ? ' is-running' : ''
          }${draft.waiting !== null ? ' is-waiting' : ''}${draft.archived ? ' is-archived' : ''}`}
          aria-current={active ? 'true' : undefined}
          aria-description={draft.unread ? 'Unread. Open the draft' : 'Open the draft'}
          data-session-id={sessionId ?? undefined}
          data-draft-key={draft.key}
          data-project-path={draft.workspacePath}
          data-inbox-section="drafts"
          data-testid={`inbox-draft-row-${sessionId ?? 'new'}`}
          data-archived={draft.archived ? 'true' : undefined}
          data-unread={draft.unread ? 'true' : undefined}
          data-running={draft.running ? 'true' : undefined}
          data-worker-running={draft.workerRunning || undefined}
          data-waiting={draft.waiting ?? undefined}
          title={tooltip}
          disabled={disabled}
          {...middleClose(owner ?? draft.workspacePath, closeDraft)}
          onClick={(event) => {
            if (sessionId !== null) select(sessionId, draft, event.currentTarget);
            else onOpenNewThreadDraft();
          }}
          onKeyDown={
            sessionId === null
              ? undefined
              : (event) => {
                  if (draft.archived && event.key === 'Enter' && event.repeat) event.preventDefault();
                  if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
                    event.preventDefault();
                    event.stopPropagation();
                    onOpenSessionMenu(
                      sessionId,
                      event.currentTarget,
                      pointFromElement(event.currentTarget),
                    );
                  }
                }
          }
        >
          <span className="inbox-row-icon" aria-hidden="true">
            {icon}
          </span>
          <span className="inbox-row-body">
            <span className="inbox-row-title-line">
              {draft.unread && (
                <span
                  className="inbox-row-unread-dot"
                  data-testid={`inbox-draft-unread-dot-${sessionId ?? 'new'}`}
                  aria-hidden="true"
                />
              )}
              <span className="inbox-row-title">{draft.snippet}</span>
              {compactDrafts && draft.attachments && (
                <span className="inbox-row-meta" data-testid="inbox-draft-count" aria-hidden="true">
                  <Paperclip size={11} />{draft.attachments.total}
                </span>
              )}
            </span>
            <span className="inbox-row-meta">{meta}</span>
          </span>
        </button>
        {sessionId !== null && (
          <button
            type="button"
            className="icon-button session-row-actions inbox-row-actions"
            aria-label={`Session actions for ${draft.snippet}`}
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            aria-controls={menuOpen ? SESSION_MENU_ID : undefined}
            title="Session actions"
            disabled={disabled}
            onClick={(event) => {
              event.stopPropagation();
              onOpenSessionMenu(sessionId, event.currentTarget);
            }}
          >
            <MoreHorizontal size={14} aria-hidden="true" />
          </button>
        )}
      </div>
    );
  }

  const caughtUp = !model.empty && inboxIsCaughtUp(model);

  /** T71: one collapsible section header (chevron + name + count). */
  function groupHead(id: InboxGroupKey, label: string, count: number) {
    const collapsed = isCollapsed(id);
    return (
      <div className="inbox-group-head" role="heading" aria-level={3}>
        <button
          type="button"
          className="inbox-group-toggle"
          data-inbox-group-toggle={id}
          data-testid={id === 'archived' ? 'inbox-archived-toggle' : `inbox-toggle-${id}`}
          aria-expanded={!collapsed}
          aria-controls={collapsed ? undefined : `inbox-group-${id}-rows`}
          title={`${collapsed ? 'Expand' : 'Collapse'} ${label} (${count})`}
          onClick={() => onToggleGroup(id)}
        >
          {collapsed ? (
            <ChevronRight size={12} aria-hidden="true" />
          ) : (
            <ChevronDown size={12} aria-hidden="true" />
          )}
          <span className="inbox-group-name">{label}</span>
          <span className="inbox-group-count">{count}</span>
        </button>
      </div>
    );
  }

  return (
    <div
      className="session-list inbox-list"
      data-testid="sidebar-inbox"
      aria-label="Inbox"
      role="region"
      aria-busy={overviewLoading && !model.empty ? 'true' : undefined}
    >
      {caughtUp && (
        <p className="inbox-caught-up" data-testid="inbox-caught-up">
          You’re all caught up.
        </p>
      )}

      {model.empty ? (
        <p className="sidebar-empty inbox-empty" data-testid="inbox-empty">
          {ready ? (
            <>
              You’re all caught up.
              <span className="inbox-empty-hint">Sessions you work on will appear here.</span>
            </>
          ) : overviewLoading ? (
            'Loading projects…'
          ) : (
            'Reading sessions…'
          )}
        </p>
      ) : (
        <>
          {model.drafts.length > 0 && (
            <section
              className={`inbox-group inbox-group-drafts${
                isCollapsed('drafts') ? ' is-collapsed' : ''
              }`}
              data-inbox-section="drafts"
              data-testid="inbox-section-drafts"
              aria-label={`Drafts, ${model.draftsTotal}`}
            >
              {groupHead('drafts', 'Drafts', model.draftsTotal)}
              {!isCollapsed('drafts') && (
                <div className="inbox-group-rows" id="inbox-group-drafts-rows">
                  {draftRows.map((draft) => renderDraftRow(draft))}
                  {model.draftOverflow.length > 0 && (
                    <button
                      ref={draftToggle}
                      type="button"
                      className="inbox-show-more"
                      data-testid="inbox-show-drafts"
                      aria-expanded={draftsExpanded}
                      aria-controls="inbox-group-drafts-rows"
                      aria-label={draftsExpanded ? 'Show fewer drafts' : `Show all ${model.draftsTotal} drafts`}
                      onClick={() => {
                        revealDraft.current = model.drafts.length - (draftPeek ? 1 : 0);
                        setExpandedDraftWorkspace(draftsExpanded ? null : model.workspacePath);
                      }}
                    >
                      <ChevronDown
                        size={12}
                        aria-hidden="true"
                        className={draftsExpanded ? 'inbox-chevron is-open' : 'inbox-chevron'}
                      />
                      <span>{draftsExpanded ? 'Show fewer' : 'Show all'}</span>
                      {!draftsExpanded && <span className="inbox-show-more-count">{model.draftsTotal}</span>}
                    </button>
                  )}
                </div>
              )}
            </section>
          )}

          {model.needs.length > 0 && (
            <section
              className={`inbox-group inbox-group-needs${
                isCollapsed('needs') ? ' is-collapsed' : ''
              }`}
              data-inbox-section="needs"
              data-testid="inbox-section-needs"
              aria-label={`Needs attention, ${model.needs.length}`}
            >
              {groupHead('needs', 'Needs attention', model.needs.length)}
              {!isCollapsed('needs') && (
                <div className="inbox-group-rows" id="inbox-group-needs-rows">
                  {model.needs.map((row) => renderSessionRow(row, 'needs'))}
                </div>
              )}
            </section>
          )}

          {model.working.length > 0 && (
            <section
              className={`inbox-group inbox-group-working${
                isCollapsed('working') ? ' is-collapsed' : ''
              }`}
              data-inbox-section="working"
              data-testid="inbox-section-working"
              aria-label={`Working, ${model.working.length}`}
            >
              {groupHead('working', 'Working', model.working.length)}
              {!isCollapsed('working') && (
                <div className="inbox-group-rows" id="inbox-group-working-rows">
                  {model.working.map((row) => renderSessionRow(row, 'working'))}
                </div>
              )}
            </section>
          )}

          {model.pinned.length > 0 && (
            <section
              className={`inbox-group inbox-group-pinned${
                isCollapsed('pinned') ? ' is-collapsed' : ''
              }`}
              data-inbox-section="pinned"
              data-testid="inbox-section-pinned"
              aria-label={`Pinned, ${model.pinned.length}`}
            >
              {groupHead('pinned', 'Pinned', model.pinned.length)}
              {!isCollapsed('pinned') && (
                <div className="inbox-group-rows" id="inbox-group-pinned-rows">
                  {model.pinned.map((row) => renderSessionRow(row, 'pinned'))}
                </div>
              )}
            </section>
          )}

          {model.recent.length > 0 && (
            <section
              className={`inbox-group inbox-group-recent${
                isCollapsed('recent') ? ' is-collapsed' : ''
              }`}
              data-inbox-section="recent"
              data-testid="inbox-section-recent"
              aria-label={`Recent, ${model.recent.length}`}
            >
              {groupHead('recent', 'Recent', model.recent.length)}
              {!isCollapsed('recent') && (
                <div className="inbox-group-rows" id="inbox-group-recent-rows">
                  {recentRows.map((row) => renderSessionRow(row, 'recent'))}
                  {model.recent.length > INBOX_RECENT_LIMIT && (
                    <button
                      type="button"
                      className="inbox-show-more"
                      data-testid="inbox-show-more"
                      aria-expanded={recentExpanded}
                      aria-controls="inbox-group-recent-rows"
                      title={
                        recentExpanded
                          ? 'Show fewer recent sessions'
                          : `Show all ${model.recent.length} recent sessions`
                      }
                      onBlur={() => { recentPress.current = null; }}
                      onKeyDown={(event) => {
                        if (event.key !== 'Enter' && event.key !== ' ') return;
                        if (event.repeat || event.nativeEvent.isComposing) {
                          event.preventDefault();
                          return;
                        }
                        recentPress.current = recentTarget(event.currentTarget);
                      }}
                      onClick={(event) => {
                        const button = event.currentTarget;
                        if (event.detail === 0 && document.activeElement === button) {
                          revealRecent.current = recentPress.current ?? recentTarget(button);
                        }
                        recentPress.current = null;
                        setRecentExpanded((value) => !value);
                      }}
                    >
                      <ChevronDown
                        size={12}
                        aria-hidden="true"
                        className={recentExpanded ? 'inbox-chevron is-open' : 'inbox-chevron'}
                      />
                      <span>{recentExpanded ? 'Show less' : 'Show more'}</span>
                      {!recentExpanded && recentHidden > 0 && (
                        <span className="inbox-show-more-count">{recentHidden}</span>
                      )}
                    </button>
                  )}
                </div>
              )}
            </section>
          )}

          {model.archived.length > 0 && (
            <section
              className={`inbox-group inbox-group-archived${
                !archivedExpanded ? ' is-collapsed' : ''
              }`}
              data-inbox-section="archived"
              data-testid="inbox-section-archived"
              aria-label={`Archived, ${model.archivedTotal}`}
            >
              {groupHead('archived', 'Archived', model.archivedTotal)}
              {(archivedExpanded || archivedRows.length > 0) && (
                <div className="inbox-group-rows" id="inbox-group-archived-rows">
                  {archivedRows.map((row) => renderSessionRow(row, 'archived'))}
                  {archivedRows.length > 0 &&
                    archivedExpanded &&
                    model.archivedTotal > model.archived.length && (
                      <p className="inbox-group-note">
                        Showing {model.archived.length} of {model.archivedTotal} archived sessions.
                      </p>
                    )}
                  {archivedRows.length > 0 && !archivedExpanded && (
                    <p className="inbox-group-note">
                      Showing the open archived session. Expand Archived to see all{' '}
                      {model.archivedTotal}.
                    </p>
                  )}
                </div>
              )}
            </section>
          )}
        </>
      )}

      {overviewLoading && !model.empty && (
        <p className="sidebar-empty sidebar-overview-status" role="status">
          <Loader2 size={12} className="spin" aria-hidden="true" />
          Loading projects…
        </p>
      )}
      {overviewError !== null && (
        <div className="sidebar-overview-error" role="alert">
          <span>Couldn’t load other projects.</span>
          {onRetryOverview && (
            <button
              type="button"
              className="button button-quiet sidebar-overview-retry"
              onClick={onRetryOverview}
            >
              Retry
            </button>
          )}
        </div>
      )}
      {overviewTruncated && (
        <p className="sidebar-overview-note">
          Showing the 200 most recent sessions across projects. Pick a project for its full list.
        </p>
      )}
    </div>
  );
}
