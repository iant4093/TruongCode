// Shared cross-workspace session row for the Home recents column and the
// global Search sessions results: icon + title + project name + relative time.
// Clicking opens the session in its own workspace (the host switches runtime).
// T20 adds a small pin marker and, for Search's "Show archived" rows, an
// "Archived" badge plus a separate Unarchive action (a wrapper div keeps the
// two buttons from nesting).
import { Archive, ArchiveRestore, Loader2, MessageSquare, Pin } from 'lucide-react';
import type { HomeSession } from '../contract';
import { formatRelativeTime } from '../lib/format';
import { homeSessionMeta, homeSessionProject, homeSessionTitle } from '../lib/home';

export function SessionResultRow({
  session,
  now,
  loading = false,
  archived = false,
  pinned = false,
  onOpen,
  onUnarchive,
}: {
  session: HomeSession;
  now: number;
  loading?: boolean;
  archived?: boolean;
  pinned?: boolean;
  onOpen: (sessionId: string) => void;
  /** Present on Search rows when the session is archived (Unarchive button). */
  onUnarchive?: (sessionId: string) => void;
}) {
  const title = homeSessionTitle(session);
  const project = homeSessionProject(session);
  const meta = homeSessionMeta(session, now);
  return (
    <div className={`session-result-wrap${archived ? ' is-archived' : ''}`}>
      <button
        type="button"
        className={`session-result-row${archived ? ' is-archived' : ''}`}
        onClick={() => onOpen(session.id)}
        disabled={loading}
        title={`${title} — ${session.workspace_path} · ${formatRelativeTime(session.updated_at, now)}${
          archived ? ' · Archived' : ''
        }`}
        aria-label={`${title} — ${meta}${archived ? ' — Archived' : ''}`}
      >
        <span className="session-result-icon" aria-hidden="true">
          {loading ? (
            <Loader2 size={14} className="spin" />
          ) : archived ? (
            <Archive size={14} />
          ) : (
            <MessageSquare size={14} />
          )}
        </span>
        <span className="session-result-title">{title}</span>
        {pinned && (
          <span className="session-result-pin" aria-hidden="true" title="Pinned">
            <Pin size={11} strokeWidth={1.8} />
          </span>
        )}
        {archived && <span className="session-result-badge">Archived</span>}
        <span className="session-result-project" title={session.workspace_path}>
          {loading ? 'Opening…' : project}
        </span>
        <span className="session-result-time">{loading ? '' : formatRelativeTime(session.updated_at, now)}</span>
      </button>
      {archived && onUnarchive && (
        <button
          type="button"
          className="session-result-unarchive"
          aria-label={`Unarchive ${title}`}
          title="Show this session in the sidebar and recents again"
          onClick={() => onUnarchive(session.id)}
        >
          <ArchiveRestore size={13} aria-hidden="true" />
          <span>Unarchive</span>
        </button>
      )}
    </div>
  );
}
