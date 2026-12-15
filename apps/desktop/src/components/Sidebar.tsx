// Template Codex Dark sidebar: brand, New session action, scrollable session
// list (nested subagent children) with an opencode-style title search
// (Cmd/Ctrl+K), the bottom workspace/runtime status card and the Settings nav
// item. macOS gets a drag spacer for the overlay titlebar.
import { useEffect, useMemo, useRef, useState } from 'react';
import {
  CornerDownRight,
  Loader2,
  MessageSquare,
  Plus,
  Search,
  Settings as SettingsIcon,
  X,
} from 'lucide-react';
import type { WorkbenchState } from '../lib/workbench';
import { totalUsage } from '../lib/ledger';
import { formatCost, formatTokens, modeLabel, modelDisplayName } from '../lib/format';
import { filterSessionRows, layoutSessions, sessionTitle } from '../lib/sessions';
import {
  sessionMeta,
  workspaceBasename,
  type AppView,
} from '../lib/view';
import { versionLabel } from '../lib/update';
import { isTauri } from '../lib/tauri';

export type ShellPhase = 'loading' | 'setup' | 'ready';

const nativeMacTitlebar = typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);
const shortcutHint =
  typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent) ? '⌘N' : 'Ctrl N';
const searchShortcutHint =
  typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent) ? '⌘K' : 'Ctrl K';

export function Sidebar({
  view,
  phase,
  board,
  pendingSessionId,
  resyncing,
  locked,
  appVersion,
  searchFocusSignal,
  onNewSession,
  onSelectSession,
  onOpenWorkspace,
  onOpenSettings,
}: {
  view: AppView;
  phase: ShellPhase;
  board: WorkbenchState;
  pendingSessionId: string | null;
  resyncing: boolean;
  /** True while an update is installing; navigation/conflicting actions lock. */
  locked: boolean;
  appVersion: string | null;
  /** Monotonic signal from Cmd/Ctrl+K: focus and select the session search field. */
  searchFocusSignal: number;
  onNewSession: () => void;
  onSelectSession: (sessionId: string) => void;
  onOpenWorkspace: () => void;
  onOpenSettings: () => void;
}) {
  const [now, setNow] = useState(() => Date.now());
  const [query, setQuery] = useState('');
  const searchRef = useRef<HTMLInputElement>(null);
  const appliedSearchSignal = useRef(0);
  const lastWorkspacePath = useRef(board.workspacePath);

  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const rows = useMemo(() => layoutSessions(board.sessions), [board.sessions]);
  const visibleRows = useMemo(() => filterSessionRows(rows, query), [rows, query]);
  const telemetry = useMemo(() => totalUsage(board.turns), [board.turns]);
  const pending = pendingSessionId !== null || resyncing;
  const ready = phase === 'ready';
  const versionText = versionLabel(appVersion);
  const canOpenWorkspace = phase !== 'loading' && pendingSessionId === null && !resyncing;
  const showSearch = rows.length > 0;
  const filtering = query.trim().length > 0;

  // Cmd/Ctrl+K bumps `searchFocusSignal` in the app shell (which owns the
  // modal/loading/update guards); focus the field and select the current query
  // so typing starts a fresh search.
  useEffect(() => {
    if (searchFocusSignal === appliedSearchSignal.current) return;
    appliedSearchSignal.current = searchFocusSignal;
    if (searchFocusSignal <= 0) return;
    const input = searchRef.current;
    if (input) {
      input.focus();
      input.select();
    }
  }, [searchFocusSignal, showSearch]);

  // A workspace switch clears the session list; drop any stale query so the
  // next workspace's threads are never hidden by it.
  useEffect(() => {
    if (rows.length === 0 && query.length > 0) {
      setQuery('');
    }
  }, [rows.length, query]);

  // Even when the new workspace already has sessions (so the list never goes
  // empty), a workspace change starts with a clean search field.
  useEffect(() => {
    if (lastWorkspacePath.current === board.workspacePath) return;
    lastWorkspacePath.current = board.workspacePath;
    setQuery('');
  }, [board.workspacePath]);

  // Cmd/Ctrl+N and `/new` create a thread through the app shell (not the
  // button below): clear the filter as soon as the new-session boot starts so
  // the fresh active thread is visible instead of hidden by a stale query.
  useEffect(() => {
    if (pendingSessionId === '__new__' && query.length > 0) {
      setQuery('');
    }
  }, [pendingSessionId, query]);

  // Starting a fresh thread clears the filter so the new active session is
  // visible even if a previous search would have hidden it.
  function handleNewSession() {
    setQuery('');
    onNewSession();
  }

  const runtime =
    phase === 'ready'
      ? { label: board.busy ? 'Running' : 'Connected', dot: 'is-connected' }
      : phase === 'setup'
        ? { label: 'Get started', dot: 'is-warn' }
        : { label: 'Starting…', dot: '' };

  return (
    <aside className="app-sidebar" aria-label="Workspace and sessions">
      {isTauri() && nativeMacTitlebar && (
        <div className="sidebar-titlebar" data-tauri-drag-region />
      )}
      <div className="app-brand" data-tauri-drag-region>
        <img src="/app-icon.png" width={23} height={23} alt="" />
        <span>TruongCode</span>
      </div>

      <nav aria-label="Primary navigation" className="sidebar-nav">
        <button
          type="button"
          className="nav-item new-session-item"
          onClick={handleNewSession}
          disabled={!ready || pending || locked}
          title={shortcutHint ? `New session (${shortcutHint})` : 'New session'}
        >
          <Plus size={16} strokeWidth={1.8} aria-hidden="true" />
          <span>New session</span>
          <span className="nav-item-aside">{shortcutHint}</span>
        </button>

        <div className="sidebar-section-label">Sessions</div>

        {showSearch && (
          <div className="session-search">
            <Search size={13} className="session-search-icon" aria-hidden="true" />
            <input
              ref={searchRef}
              type="search"
              className="session-search-input"
              placeholder="Search sessions…"
              aria-label="Search sessions"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Escape' && query.length > 0) {
                  event.preventDefault();
                  event.stopPropagation();
                  setQuery('');
                }
              }}
              autoComplete="off"
              spellCheck={false}
              enterKeyHint="search"
            />
            {query.length > 0 ? (
              <button
                type="button"
                className="session-search-clear"
                aria-label="Clear session search"
                title="Clear search"
                onClick={() => {
                  setQuery('');
                  searchRef.current?.focus();
                }}
              >
                <X size={12} aria-hidden="true" />
              </button>
            ) : (
              <kbd className="session-search-kbd" aria-hidden="true" title={`Focus search (${searchShortcutHint})`}>
                {searchShortcutHint}
              </kbd>
            )}
          </div>
        )}

        {showSearch && filtering && visibleRows.length > 0 && (
          <div className="session-search-meta">
            {visibleRows.length} of {rows.length} {rows.length === 1 ? 'session' : 'sessions'}
          </div>
        )}

        <div className="session-list" aria-label="Session history">
          {rows.length === 0 ? (
            <p className="sidebar-empty">
              {ready
                ? 'No sessions yet. Send a prompt to start the first thread.'
                : phase === 'setup'
                  ? 'Sessions appear once you connect a provider.'
                  : 'Reading sessions…'}
            </p>
          ) : visibleRows.length === 0 ? (
            <p className="sidebar-empty session-search-empty" role="status">
              No sessions match “{query.trim()}”
            </p>
          ) : (
            visibleRows.map((row) => {
              const active = row.session.id === board.activeSessionId;
              const loading = row.session.id === pendingSessionId;
              const title = sessionTitle(row.session);
              return (
                <button
                  key={row.session.id}
                  type="button"
                  className={`nav-item session-row${active ? ' is-active' : ''}${
                    row.isChild ? ' is-child' : ''
                  }${loading ? ' is-loading' : ''}`}
                  aria-current={active ? 'true' : undefined}
                  title={title}
                  disabled={!ready || pending || locked}
                  onClick={() => onSelectSession(row.session.id)}
                >
                  <span className="session-row-icon" aria-hidden="true">
                    {loading ? (
                      <Loader2 size={14} className="spin" />
                    ) : row.isChild ? (
                      <CornerDownRight size={14} />
                    ) : (
                      <MessageSquare size={14} />
                    )}
                  </span>
                  <span className="session-row-text">
                    <span className="session-row-title">{title}</span>
                    <span className="session-row-meta">
                      {loading ? 'Opening…' : sessionMeta(row.session, now)}
                    </span>
                  </span>
                </button>
              );
            })
          )}
        </div>

        <button
          type="button"
          className="sidebar-resources"
          onClick={onOpenWorkspace}
          disabled={!canOpenWorkspace || locked}
          aria-label={`Open another workspace. Current workspace: ${board.workspacePath || 'none'}`}
          title="Open another workspace"
        >
          <div className="resource-row">
            <span>Workspace</span>
            <span className="resource-value" title={board.workspacePath || 'No workspace'}>
              {workspaceBasename(board.workspacePath)}
            </span>
          </div>
          <div className="resource-row">
            <span>Runtime</span>
            <span className="resource-value resource-runtime">
              <span className={`ws-dot ${runtime.dot}`.trim()} aria-hidden="true" />
              <span>{runtime.label}</span>
            </span>
          </div>
          <div className="resource-row">
            <span>Mode</span>
            <span>{ready ? modeLabel(board.mode) : '—'}</span>
          </div>
          <div className="resource-row">
            <span>Model</span>
            <span
              className="resource-value"
              title={board.modelId || 'No model selected'}
            >
              {board.modelId ? modelDisplayName(board.modelId) : '—'}
            </span>
          </div>
          <div className="resource-row">
            <span>Tokens</span>
            <span className="tabular">
              {ready
                ? `${formatTokens(telemetry.inputTokens + telemetry.outputTokens)} · ${formatCost(
                    telemetry.costUsd,
                  )}`
                : '—'}
            </span>
          </div>
        </button>

        <button
          type="button"
          className={`nav-item${view === 'settings' ? ' is-active' : ''}`}
          aria-current={view === 'settings' ? 'page' : undefined}
          disabled={locked && view !== 'settings'}
          onClick={onOpenSettings}
        >
          <SettingsIcon size={16} strokeWidth={1.6} aria-hidden="true" />
          <span>Settings</span>
          {versionText && <span className="nav-item-aside">{versionText}</span>}
        </button>
      </nav>
    </aside>
  );
}
