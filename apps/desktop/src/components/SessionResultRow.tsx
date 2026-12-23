// Shared cross-workspace session row for the Home recents column and the
// global Search sessions results: icon + title + project name + relative time.
// Clicking opens the session in its own workspace (the host switches runtime).
// T20 adds a small pin marker and, for Search's "Show archived" rows, an
// "Archived" badge plus a separate Unarchive action (a wrapper div keeps the
// two buttons from nesting).
// T24: Search full-text hits add a match count and up to two plain-text
// snippets with safe query highlights (host UTF-16 offsets split into React
// text segments — never HTML).
// T31: unread rows show a dot + bolder title; muted rows carry a quiet BellOff
// marker; hidden Search rows show a Hidden badge with a separate Unhide button
// (the same affordance as Archived/Unarchive, shown only under "Show hidden").
import {
  Archive,
  ArchiveRestore,
  BellOff,
  Eye,
  EyeOff,
  Loader2,
  MessageSquare,
  Pin,
} from 'lucide-react';
import type { MouseEvent, SyntheticEvent } from 'react';
import { resultFieldBlocked, RESULT_KEYS } from '../lib/sessionResultKeys';
import { backgroundGesture } from '../lib/tabBackground';
import type { HomeSession, SessionSearchHit } from '../contract';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';
import { formatRelativeTime } from '../lib/format';
import { homeSessionMeta, homeSessionProject, homeSessionTitle } from '../lib/home';
import {
  highlightSegments,
  matchCountLabel,
  sourceLabel,
  type HighlightSegment,
} from '../lib/search';

export type BackgroundOpen = (session: HomeSession, anchor: HTMLButtonElement) => void;

function SnippetText({
  text,
  highlights,
}: {
  text: string;
  highlights: SessionSearchHit['snippets'][number]['highlights'];
}) {
  const segments: HighlightSegment[] = highlightSegments(text, highlights);
  return (
    <>
      {segments.map((segment, index) =>
        segment.match ? (
          <mark className="search-snippet-hit" key={index}>
            {segment.text}
          </mark>
        ) : (
          <span key={index}>{segment.text}</span>
        ),
      )}
    </>
  );
}

export function SessionResultRow({
  session,
  projectLabel,
  now,
  loading = false,
  archived = false,
  pinned = false,
  unread = false,
  muted = false,
  running = false,
  hidden = false,
  search,
  matchKind,
  canActivate,
  onOpen,
  onPickSnippet,
  onBackground,
  onUnarchive,
  onUnhide,
  onOpenMenu,
}: {
  session: HomeSession;
  projectLabel?: string;
  now: number;
  loading?: boolean;
  archived?: boolean;
  pinned?: boolean;
  /** T31: unread mark (already suppressed when muted by the caller). */
  unread?: boolean;
  /** T31: muted marker (BellOff). */
  muted?: boolean;
  /** T56: this session's turn is running (maybe in the background). */
  running?: boolean;
  /** T31: hidden badge + Unhide button (Search "Show hidden" rows). */
  hidden?: boolean;
  /** T24 full-text hit: match count + snippets rendered under the title line. */
  search?: Pick<SessionSearchHit, 'match_count' | 'snippets'>;
  matchKind?: 'Exact ID' | 'Text match';
  canActivate?: () => boolean;
  onOpen: (sessionId: string) => void;
  onPickSnippet?: (index: number) => void;
  onBackground?: BackgroundOpen;
  /** Present on Search rows when the session is archived (Unarchive button). */
  onUnarchive?: (sessionId: string) => void;
  /** Present on Search rows when the session is hidden (Unhide button, T31). */
  onUnhide?: (sessionId: string) => void;
  /** T27: open the existing session actions menu at the right-click pointer. */
  onOpenMenu?: (session: HomeSession, anchor: HTMLElement, point: ContextMenuPoint) => void;
}) {
  const title = homeSessionTitle(session);
  const project = projectLabel ?? homeSessionProject(session);
  const meta = projectLabel
    ? [...new Set([project, session.workspace_path]), formatRelativeTime(session.updated_at, now)].join(' · ')
    : homeSessionMeta(session, now);
  const matchLabel = search ? matchCountLabel(search.match_count) : '';
  const snippets = search?.snippets ?? [];
  const hasSnippets = snippets.length > 0;
  const mac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
  const hint = onBackground && !hidden && !archived && session.parent_id === null
    ? `Open in background tab with ${mac ? '⌘' : 'Ctrl'}-click, middle-click, or the action menu (Shift+F10).`
    : undefined;

  // The row, snippet, secondary action and context menu must all
  // refer to the still-visible result, including keyboard activation.
  function guard(event: SyntheticEvent<HTMLElement>) {
    if (canActivate && (resultFieldBlocked(event.currentTarget) || !canActivate())) {
      event.preventDefault();
      event.stopPropagation();
    }
  }
  const prefix = matchKind ? matchKind + ' — ' : '';

  function choose(event: MouseEvent<HTMLButtonElement>) {
    if (event.defaultPrevented) return;
    if (onBackground && backgroundGesture(event, mac)) {
      event.preventDefault();
      event.stopPropagation();
      if (hint) onBackground(session, event.currentTarget);
    } else if (event.button === 0 && event.type === 'click') {
      const snippet = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-snippet-index]') : null;
      if (onPickSnippet && snippet && event.currentTarget.contains(snippet)) {
        onPickSnippet(Number(snippet.dataset.snippetIndex));
      } else {
        onOpen(session.id);
      }
    }
  }
  return (
    <div
      className={`session-result-wrap${archived ? ' is-archived' : ''}${
        hidden ? ' is-hidden' : ''
      }${unread ? ' is-unread' : ''}${muted ? ' is-muted' : ''}${running ? ' is-running' : ''}${
        hasSnippets ? ' has-snippets' : ''
      }`}
      onClickCapture={guard}
      onAuxClickCapture={guard}
      onContextMenuCapture={guard}
      onKeyDownCapture={(event) => {
        if (!canActivate) return;
        const menu = event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10');
        if (!menu && event.key !== 'Enter' && event.key !== ' ') return;
        if (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
            event.altKey || event.metaKey || event.ctrlKey || (!menu && event.shiftKey)) {
          event.preventDefault();
          event.stopPropagation();
        } else guard(event);
      }}
      onContextMenu={
        onOpenMenu
          ? (event) => {
              event.preventDefault();
              event.stopPropagation();
              const row =
                event.currentTarget.querySelector<HTMLElement>('.session-result-row') ??
                event.currentTarget;
              onOpenMenu(session, row, { x: event.clientX, y: event.clientY });
            }
          : undefined
      }
    >
      <button
        // A pending metadata check may only complete on the original row.
        key={JSON.stringify([session.id, session.workspace_path, session.created_at, session.parent_id, archived, hidden])}
        type="button"
        className={`session-result-row${archived ? ' is-archived' : ''}${
          hidden ? ' is-hidden' : ''
        }${unread ? ' is-unread' : ''}${muted ? ' is-muted' : ''}${running ? ' is-running' : ''}${
          hasSnippets ? ' has-search' : ''
        }`}
        data-unread={unread ? 'true' : undefined}
        data-muted={muted ? 'true' : undefined}
        data-hidden={hidden ? 'true' : undefined}
        data-running={running ? 'true' : undefined}
        data-result-item=""
        aria-keyshortcuts={RESULT_KEYS}
        aria-description={hint}
        onMouseDown={(event) => {
          // Keep the search caret and suppress native middle-button scrolling.
          if (onBackground && backgroundGesture(event, mac)) event.preventDefault();
        }}
        onAuxClick={choose}
        onClick={choose}
        onKeyDown={(event) => {
          if (
            onOpenMenu &&
            (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))
          ) {
            event.preventDefault();
            event.stopPropagation();
            onOpenMenu(session, event.currentTarget, pointFromElement(event.currentTarget));
          }
        }}
        disabled={loading}
        title={`${prefix}${title} — ${session.workspace_path} · ${formatRelativeTime(session.updated_at, now)}${
          archived ? ' · Archived' : ''
        }${hidden ? ' · Hidden' : ''}${unread ? ' · Unread' : ''}${
          muted ? ' · Muted' : ''
        }${running ? ' · Running' : ''}${search ? ` · ${matchLabel}` : ''}${hint ? '\n' + hint : ''}`}
        aria-label={`${prefix}${title} — ${meta}${archived ? ' — Archived' : ''}${
          hidden ? ' — Hidden' : ''
        }${unread ? ' — Unread' : ''}${muted ? ' — Muted' : ''}${
          running ? ' — Running' : ''
        }${search ? ` — ${matchLabel}` : ''}`}
      >
        <span className="session-result-icon" aria-hidden="true">
          {loading ? (
            <Loader2 size={14} className="spin" />
          ) : archived ? (
            <Archive size={14} />
          ) : hidden ? (
            <EyeOff size={14} />
          ) : (
            <MessageSquare size={14} />
          )}
        </span>
        <span className="session-result-content">
          {matchKind && (
            <span className="session-result-snippet">
              <span className="session-result-badge">{matchKind}</span>
            </span>
          )}
          <span className="session-result-line">
            {running && (
              <span
                className="session-result-running"
                data-testid={`session-result-running-${session.id}`}
                title="Turn running"
              >
                <Loader2 size={12} className="spin" aria-hidden="true" />
                <span className="sr-only">Running</span>
              </span>
            )}
            {unread && (
              <span
                className="session-result-unread-dot"
                data-testid={`session-result-unread-dot-${session.id}`}
                aria-hidden="true"
              />
            )}
            <span className="session-result-title">{title}</span>
            {pinned && (
              <span className="session-result-pin" aria-hidden="true" title="Pinned">
                <Pin size={11} strokeWidth={1.8} />
              </span>
            )}
            {muted && (
              <span
                className="session-result-muted"
                data-testid={`session-result-muted-icon-${session.id}`}
                aria-hidden="true"
                title="Muted"
              >
                <BellOff size={11} strokeWidth={1.8} />
              </span>
            )}
            {archived && <span className="session-result-badge">Archived</span>}
            {hidden && <span className="session-result-badge session-result-hidden-badge">Hidden</span>}
            {search && <span className="session-result-count">{matchLabel}</span>}
            <span className="session-result-project" title={session.workspace_path}>
              {loading ? 'Opening…' : project}
            </span>
            <span className="session-result-time">
              {loading ? '' : formatRelativeTime(session.updated_at, now)}
            </span>
          </span>
          {hasSnippets && (
            <span className="session-result-snippets">
              {snippets.map((snippet, index) => (
                <span
                  className="session-result-snippet"
                  key={`${snippet.source}-${index}`}
                  data-source={snippet.source}
                  data-snippet-index={index}
                >
                  <span className="session-result-source">{sourceLabel(snippet.source)}</span>
                  <span className="session-result-snippet-text">
                    <SnippetText text={snippet.text} highlights={snippet.highlights} />
                  </span>
                </span>
              ))}
            </span>
          )}
        </span>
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
      {hidden && onUnhide && (
        <button
          type="button"
          className="session-result-unarchive session-result-unhide"
          aria-label={`Unhide ${title}`}
          title="Show this session in the sidebar, Home and recents again"
          onClick={() => onUnhide(session.id)}
        >
          <Eye size={13} aria-hidden="true" />
          <span>Unhide</span>
        </button>
      )}
    </div>
  );
}
