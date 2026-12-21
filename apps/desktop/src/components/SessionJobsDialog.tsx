import { useLayoutEffect, useRef } from 'react';
import { Activity, Copy, RefreshCw, Square, X } from 'lucide-react';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { formatDuration } from '../lib/format';
import { canStopJob, jobStatus, type JobsAction, type SessionJobsReview } from '../lib/sessionJobs';
import { getContextMenuRequest } from './ContextMenu';
import { Spinner } from './ui';

interface Props {
  review: SessionJobsReview;
  onChoose: (action: JobsAction) => void;
  onClose: () => void;
}

/** Rendering, focus changes, and returning from a permission prompt never
 * issue native commands. A job row is the user's explicit output request. */
export function SessionJobsDialog({ review, onChoose, onClose }: Props) {
  const { rows, pending, output, confirming, error, notice, copy } = review;
  const authorizing = copy?.phase === 'checking' || copy?.phase === 'ready';
  const writing = copy?.phase === 'writing';
  const canCopy = !!output?.lines.join('\n') && !confirming && !authorizing && !writing;
  const chosen = output?.job ?? (pending && pending.type !== 'list' ? pending.row : undefined);
  const panel = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  const stop = useRef<HTMLButtonElement>(null);
  const keep = useRef<HTMLButtonElement>(null);
  const copyButton = useRef<HTMLButtonElement>(null);
  const held = useRef<'stop' | 'copy' | null>(null);
  const tail = useRef<HTMLPreElement>(null);
  const followTail = useRef(true);
  const cancel = () => confirming || authorizing ? onChoose({ type: 'cancel' }) : onClose();

  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel: cancel });
  useLayoutEffect(() => {
    if (confirming || authorizing) keep.current?.focus();
    else if (held.current === 'stop' && stop.current) stop.current.focus();
    else if (held.current === 'copy' && canCopy) copyButton.current?.focus();
    else if (!panel.current?.contains(document.activeElement)) close.current?.focus({ preventScroll: true });
    held.current = confirming ? 'stop' : authorizing || writing ? 'copy' : null;
  }, [review, confirming, authorizing, writing, canCopy]);

  // Start at the newest line. A wrapped confirmation footer changes the
  // reader height in a narrow window. Keep the tail pinned unless the user
  // deliberately scrolled back to review an earlier line.
  useLayoutEffect(() => {
    const reader = tail.current;
    if (!reader) return;
    followTail.current = true;
    const pin = () => { if (followTail.current) reader.scrollTop = reader.scrollHeight; };
    pin();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(pin);
    observer.observe(reader);
    return () => observer.disconnect();
  }, [output]);
  useLayoutEffect(() => {
    if (tail.current && followTail.current) tail.current.scrollTop = tail.current.scrollHeight;
  }, [confirming, copy]);

  const loading = pending?.type === 'list' ? 'Loading jobs…'
    : pending?.type === 'read' ? 'Reading output…' : 'Requesting stop…';
  return <div className="modal-backdrop" onMouseDown={(event) => {
    if (event.target === event.currentTarget) cancel();
  }}>
    <div className="panel confirm-dialog session-jobs" role="dialog" aria-modal="true"
      aria-labelledby="jobs-title" ref={panel} tabIndex={-1}
      onKeyDown={(e) => {
        if (e.key === 'o' && output && canCopy && !e.repeat && !e.defaultPrevented && !e.ctrlKey && !e.altKey &&
            !e.shiftKey && !e.metaKey && !e.nativeEvent.isComposing && e.keyCode !== 229 && !getContextMenuRequest()) {
          e.preventDefault();
          e.stopPropagation();
          onChoose({ type: 'copy', row: output.job });
        }
        if (e.repeat && (e.key === 'Enter' || e.key === ' ') && e.target instanceof HTMLButtonElement) {
          e.preventDefault();
        }
      }}>
      <header className="jobs-head">
        <Activity size={17} aria-hidden="true" />
        <h3 id="jobs-title">Background jobs</h3>
        <button type="button" className="icon-button" aria-label="Refresh jobs" title="Refresh jobs"
          disabled={!!confirming || writing || (!!pending && pending.type !== 'read')}
          onClick={(e) => { if (e.detail < 2) onChoose({ type: 'list' }); }}>
          <RefreshCw size={15} aria-hidden="true" />
        </button>
        <button type="button" ref={close} className="icon-button" aria-label="Close background jobs"
          title="Close (Esc)" onClick={onClose}>
          <X size={17} aria-hidden="true" />
        </button>
      </header>
      <div className="jobs-body" data-empty={!rows.length || undefined}>
        {rows.length > 0 && (
          <div className="jobs-list" role="group" aria-label="Jobs in this chat" onKeyDown={(event) => {
            if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey ||
                event.shiftKey || event.nativeEvent.isComposing || !(event.target instanceof HTMLButtonElement)) return;
            const buttons = Array.from(event.currentTarget.querySelectorAll('button'));
            const current = buttons.indexOf(event.target);
            if (current < 0) return;
            const last = buttons.length - 1;
            // Arrow navigation is local. Enter or a click explicitly reads.
            const next = event.key === 'Home' ? 0 : event.key === 'End' ? last
              : ['ArrowUp', 'ArrowLeft'].includes(event.key) ? Math.max(0, current - 1)
                : ['ArrowDown', 'ArrowRight'].includes(event.key) ? Math.min(last, current + 1) : null;
            if (next !== null) {
              event.preventDefault();
              buttons[next]?.focus();
            }
          }}>
            {rows.map((row) => (
              <button key={row.notification_id} type="button" className="jobs-row"
                aria-pressed={row === chosen} aria-label={'Read output for ' + row.id + ', ' + jobStatus(row)}
                disabled={!!pending || !!confirming || writing}
                onClick={(e) => { if (e.detail < 2) onChoose({ type: 'read', row }); }}>
                <code className="mono">{row.id}</code>
                <span className="jobs-meta">
                  <span data-active={row.status === 'running' || undefined}>{jobStatus(row)}</span>
                  <span>{formatDuration(row.elapsed_ms)}</span>
                </span>
              </button>
            ))}
          </div>
        )}
        <section className="jobs-reader" aria-label="Job details">
          {pending ? (
            <span className="jobs-placeholder" role="status"><Spinner size={15} />{loading}</span>
          ) : error ? (
            <div className="jobs-placeholder" role="alert">{error}</div>
          ) : output ? (
            <>
              <div className="jobs-reader-head">
                <code className="mono">{output.job.id}</code>
                <span>{jobStatus(output.job)} · {formatDuration(output.job.elapsed_ms)}</span>
                <button type="button" ref={copyButton} disabled={!canCopy} aria-keyshortcuts="O"
                  className="icon-button jobs-copy" aria-label="Copy output" title="Check access and copy output (O)"
                  onClick={(e) => { if (e.detail < 2) onChoose({ type: 'copy', row: output.job }); }}>
                  <Copy size={14} aria-hidden="true" />
                </button>
              </div>
              <pre ref={tail} className="jobs-output mono" tabIndex={confirming ? -1 : 0} dir="ltr"
                onScroll={({ currentTarget }) => {
                  followTail.current = currentTarget.scrollHeight - currentTarget.clientHeight - currentTarget.scrollTop <= 2;
                }}
                aria-label={'Output for ' + output.job.id} role="region">
                {output.lines.join('\n') || 'No output yet.'}
              </pre>
            </>
          ) : (
            <p className="jobs-placeholder" role="status">
              {notice ?? (rows.length ? 'Select a job to read its latest output.' : 'No background jobs in this chat.')}
            </p>
          )}
        </section>
      </div>
      {confirming ? (
        <footer className="jobs-footer" role="group" aria-labelledby="jobs-stop-label">
          <span id="jobs-stop-label" role="alert">Stop <code className="mono">{confirming.id}</code>? This can’t be undone.</span>
          <button type="button" className="button button-danger" onClick={(event) => {
            if (event.detail < 2) onChoose({ type: 'stop', row: confirming });
          }}>Stop job</button>
          <button ref={keep} type="button" className="button" onClick={cancel}>Keep running</button>
        </footer>
      ) : authorizing && output ? (
        <footer className="jobs-footer" role="group" aria-labelledby="jobs-copy-label">
          <span id="jobs-copy-label" role="status">
            {copy.phase === 'checking' ? 'Checking output…' : output.clipped
              ? 'Copy only the lines shown?' : 'Copy reviewed output?'}
          </span>
          {copy.phase === 'ready' && (
            <button type="button" className="button" onClick={(event) => {
              if (event.detail < 2) onChoose({ type: 'copy-now', row: output.job });
            }}>Copy now</button>
          )}
          <button ref={keep} type="button" className="button" onClick={cancel}>Cancel</button>
        </footer>
      ) : (
        <footer className="jobs-footer">
          <span role="status">{writing ? 'Copying output…' : copy?.phase === 'failed' ? 'Couldn’t copy output.'
            : copy?.phase === 'copied' ? 'Copied reviewed lines.'
              : output?.clipped ? 'Some output is hidden or trimmed.' : 'Refresh to see changes.'}</span>
          {output && !writing && <>
            <button type="button" className="button" onClick={(event) => {
              if (event.detail < 2) onChoose({ type: 'read', row: output.job });
            }}>Refresh output</button>
            {canStopJob(output.job) && (
              <button ref={stop} type="button" className="button button-quiet button-danger-quiet"
                onClick={(event) => { if (event.detail < 2) onChoose({ type: 'confirm', row: output.job }); }}>
                <Square size={12} aria-hidden="true" />Stop…
              </button>
            )}
          </>}
        </footer>
      )}
    </div>
  </div>;
}
