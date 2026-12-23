import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import {
  attachWorkspaceContext, discardWorkspaceContext, previewWorkspaceContext,
  type ReadLocalContext, type WorkspaceContextPreview, type WorkspaceContextTarget,
} from '../contract';
import {
  CONTEXT_CHANGED, matchesWorkspaceAttachment, matchesWorkspacePreview, validContextTicket,
  validWorkspaceLines, workspaceContextError, type WorkspaceContextRead,
} from '../lib/workspaceContext';

export interface WorkspaceReview {
  target: WorkspaceContextTarget;
  read: WorkspaceContextRead;
  current(): boolean;
  finish(close: () => void, file?: ReadLocalContext, lines?: string | null): void;
}

function discard(ticket: string | undefined) {
  if (validContextTicket(ticket)) void discardWorkspaceContext(ticket).catch(() => {});
}

/** Mounted only by the explicit file action. During the native read, keep
 * Cancel inline so a permission request can own focus and the top layer. */
export function WorkspaceContextReview({ review, permissionOpen }: {
  review: WorkspaceReview;
  permissionOpen: boolean;
}) {
  const id = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const sequence = useRef(0);
  const ticket = useRef<string | null>(null);
  const [lines, setLines] = useState(review.target.lines ?? '');
  const [preview, setPreview] = useState<WorkspaceContextPreview | null>(null);
  const [error, setError] = useState('');
  const [phase, setPhase] = useState<'reading' | 'review' | 'attaching'>('reading');
  const invalid = !!lines && !validWorkspaceLines(lines);
  const waiting = phase === 'reading';
  const attaching = phase === 'attaching';

  function retire() {
    sequence.current++;
    discard(ticket.current ?? undefined);
    ticket.current = null;
  }

  function finish(file?: ReadLocalContext) {
    retire();
    review.finish(() => dialog.current?.close?.(), file, lines || null);
  }

  async function load(spec: string) {
    if (!review.current() || !review.read.ready()) return finish();
    retire();
    const run = sequence.current;
    const target = { ...review.target, lines: spec || null };
    setPreview(null);
    setError('');
    setPhase('reading');
    try {
      const result = await previewWorkspaceContext(target);
      if (sequence.current !== run || !review.current() || !matchesWorkspacePreview(target, result)) {
        discard(result?.ticket);
        if (sequence.current !== run) return;
        if (!review.current()) return finish();
        setError(CONTEXT_CHANGED);
      } else {
        ticket.current = result.ticket;
        setPreview(result);
      }
    } catch (reason) {
      if (sequence.current !== run) return;
      if (!review.current()) return finish();
      setError(workspaceContextError(reason));
    }
    setPhase('review');
  }

  useEffect(() => {
    // Start once, after any immediate replacement or StrictMode cleanup.
    const first = sequence.current;
    void Promise.resolve().then(() => {
      if (sequence.current === first) void load(review.target.lines ?? '');
    });
    return retire;
  }, [review]);

  useLayoutEffect(() => {
    if (!review.current() || (attaching && !review.read.ready())) finish();
  });

  useLayoutEffect(() => {
    if (waiting || permissionOpen) return;
    const node = dialog.current!;
    if (node.showModal) node.showModal();
    else node.setAttribute('open', '');
    field.current?.focus({ preventScroll: true });
    return () => { node.close?.(); };
  }, [waiting, permissionOpen]);

  useEffect(() => {
    if (!preview || attaching) return;
    const timer = window.setTimeout(() => {
      if (ticket.current !== preview.ticket) return;
      retire();
      setPreview(null);
      setError('Preview expired. Review the file again.');
    }, 5 * 60 * 1000);
    return () => window.clearTimeout(timer);
  }, [preview, attaching]);

  function change(value: string) {
    if (attaching) return;
    retire();
    setPreview(null);
    setError('');
    setLines(value);
  }

  async function accept() {
    if (!preview || attaching || composing.current || ticket.current !== preview.ticket ||
        preview.lines !== (lines || null) || field.current?.value !== lines) return;
    if (!review.current() || !review.read.ready()) return finish();
    const run = ++sequence.current;
    ticket.current = null; // Consume once, including clicks before React commits.
    setPhase('attaching');
    try {
      const file = await attachWorkspaceContext(preview.ticket);
      if (sequence.current !== run) return;
      if (!review.current() || !review.read.ready()) return finish();
      if (matchesWorkspaceAttachment(preview, file)) return finish(file);
      setError(CONTEXT_CHANGED);
    } catch (reason) {
      if (sequence.current !== run) return;
      setError(workspaceContextError(reason));
    }
    discard(preview.ticket);
    setPreview(null);
    setPhase('review');
  }

  function key(event: KeyboardEvent<HTMLDialogElement>) {
    event.stopPropagation();
    if (event.nativeEvent.isComposing || event.keyCode === 229 || composing.current) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      if (!event.repeat) finish();
    } else if (event.key === 'Tab' && !event.ctrlKey && !event.metaKey && !event.altKey) {
      // Include buttons on macOS without requiring Full Keyboard Access.
      event.preventDefault();
      const controls = [...event.currentTarget.querySelectorAll<HTMLElement>('button:enabled,input:enabled,pre')];
      const index = controls.findIndex(control => control === event.target);
      const next = index + (event.shiftKey ? -1 : 1);
      controls[(next + controls.length) % controls.length]?.focus();
    } else if ((event.key === 'Enter' || event.key === ' ') && event.repeat && event.target instanceof HTMLButtonElement) {
      event.preventDefault();
    } else if (event.key === 'Enter' && event.target === field.current) {
      event.preventDefault();
      if (!event.repeat && !invalid && !preview && !waiting && !attaching) void load(lines);
    }
  }

  if (permissionOpen) return null;
  if (waiting) return (
    <div className="composer-image-busy" role="status">
      Reviewing workspace file…
      <button type="button" className="button button-quiet" onClick={() => finish()}
        onKeyDown={event => {
          if (event.key === 'Escape') {
            event.preventDefault();
            event.stopPropagation();
            if (!event.repeat) finish();
          }
        }}>Cancel</button>
    </div>
  );

  return createPortal(
    <dialog className="palette-panel reference-picker workspace-context-review" ref={dialog}
      aria-labelledby={id + '-title'} aria-modal="true" onKeyDown={key}
      onCancel={event => { event.preventDefault(); if (!composing.current) finish(); }}>
      <div className="reference-head">
        <strong id={id + '-title'}>Review workspace file</strong>
      </div>
      <div className="workspace-context-details">
        <bdi className="mono">{review.target.path}</bdi>
        <div className="workspace-context-lines">
          <label htmlFor={id}>Lines</label>
          <input id={id} className="input" ref={field} value={lines} disabled={attaching} placeholder="Whole file"
            maxLength={32} spellCheck={false} autoComplete="off" autoCorrect="off"
            aria-invalid={invalid || undefined} aria-describedby={id + '-help'}
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onDrop={event => event.preventDefault()}
            onPaste={event => {
              // Single-line inputs silently join pasted rows into a different number.
              const value = event.clipboardData.getData('text/plain');
              if (!/[\r\n]/.test(value)) return;
              event.preventDefault();
              change(value.slice(0, 32).replace(/[\r\n]/g, ' '));
            }}
            onChange={event => change(event.currentTarget.value)} />
          <button type="button" className="button" disabled={invalid || !!preview || attaching}
            onClick={() => { if (!composing.current) void load(lines); }}>Preview</button>
        </div>
        <small id={id + '-help'}>Leave blank for up to 64 KiB. Use 7, 7-12 or 7- for up to 200 lines and 16 KiB.</small>
        {invalid && <span role="alert">Use a line number or a range like 7-12 or 7-.</span>}
        {error && <span role="alert">{error}</span>}
        {preview && <pre tabIndex={0} aria-label="Text to attach">{preview.file.data}</pre>}
        <small>Attach adds this text to your draft. Sending shares it with the model.</small>
      </div>
      <div className="reference-actions">
        <button type="button" className="button" onClick={() => finish()}>Cancel</button>
        <button type="button" className="button button-primary" disabled={!preview || attaching}
          onClick={() => void accept()}>{attaching ? 'Checking…' : 'Attach'}</button>
      </div>
    </dialog>,
    document.body,
  );
}
