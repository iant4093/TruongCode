// Shared cross-workspace session row for the Home recents column and the
// global Search sessions results: icon + title + project name + relative time.
// Clicking opens the session in its own workspace (the host switches runtime).
import { Loader2, MessageSquare } from 'lucide-react';
import type { HomeSession } from '../contract';
import { formatRelativeTime } from '../lib/format';
import { homeSessionMeta, homeSessionProject, homeSessionTitle } from '../lib/home';

export function SessionResultRow({
  session,
  now,
  loading = false,
  onOpen,
}: {
  session: HomeSession;
  now: number;
  loading?: boolean;
  onOpen: (sessionId: string) => void;
}) {
  const title = homeSessionTitle(session);
  const project = homeSessionProject(session);
  const meta = homeSessionMeta(session, now);
  return (
    <button
      type="button"
      className={`session-result-row${loading ? ' is-loading' : ''}`}
      onClick={() => onOpen(session.id)}
      disabled={loading}
      title={`${title} — ${session.workspace_path} · ${formatRelativeTime(session.updated_at, now)}`}
      aria-label={`${title} — ${meta}`}
    >
      <span className="session-result-icon" aria-hidden="true">
        {loading ? <Loader2 size={14} className="spin" /> : <MessageSquare size={14} />}
      </span>
      <span className="session-result-title">{title}</span>
      <span className="session-result-project" title={session.workspace_path}>
        {loading ? 'Opening…' : project}
      </span>
      <span className="session-result-time">
        {loading ? '' : formatRelativeTime(session.updated_at, now)}
      </span>
    </button>
  );
}
