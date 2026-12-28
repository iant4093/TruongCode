// Each action needs its own native review and explicit confirmation.
// Cancel owns initial focus.
import { useLayoutEffect, useRef, useState } from 'react';
import { AlertTriangle, Redo2, RotateCcw, Undo2 } from 'lucide-react';
import type { RewindAction, SessionRewindPreview } from '../contract';
import { REWIND_BUSY_MESSAGE, REWIND_CONFIRM, REWIND_RECOVERY } from '../lib/messageHistory';
import type { RewindTarget } from '../lib/rewind';
import { Spinner } from './ui';

const fileAction: Record<RewindAction, string> = {
  restore: 'Overwrite', recreate: 'Recreate', remove: 'Delete', absent: 'Keep absent',
};

const undoAdvice = 'You can redo once, until you send a message, leave this chat, change settings or reload.';

const modalCopy = {
  rewind: {
    ...REWIND_CONFIRM, count: 'Permanently removes', working: 'Rewinding…', icon: RotateCcw,
    title: 'Remove this turn and later messages and apply the reviewed file changes',
  },
  undo: {
    heading: 'Undo from this message?',
    body: 'This turn and all later messages will be removed. ' + undoAdvice,
    count: 'Removes', confirm: 'Undo', working: 'Undoing…', icon: Undo2,
    title: 'Undo this turn and later messages and apply the reviewed file changes',
  },
  redo: {
    heading: 'Redo these changes?',
    body: 'Restore the saved messages and file changes from the last Undo. Your draft will stay in the composer.',
    count: 'Restores', confirm: 'Redo', working: 'Redoing…', icon: Redo2,
    title: 'Restore the reviewed messages and file changes',
  },
} as const;

export function RewindConfirmModal({
  mode = 'rewind', replacesRedo = false, busy, blocked, blockedMessage = REWIND_BUSY_MESSAGE, error, preview, preparing,
  onCancel, onConfirm, onReview, precedingPrompt, keepFiles = false, onKeepFiles,
}: {
  mode?: keyof typeof modalCopy;
  keepFiles?: boolean;
  onKeepFiles?: () => void;
  precedingPrompt?: RewindTarget['precedingPrompt'];
  replacesRedo?: boolean;
  busy: boolean;
  blocked: boolean;
  blockedMessage?: string;
  error: string | null;
  preview: SessionRewindPreview | null;
  preparing: boolean;
  onCancel: () => void;
  onConfirm: () => void;
  onReview: () => void;
}) {
  const panelRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const reviewed = !preparing && !blocked && !error && preview &&
    (keepFiles ? mode !== 'rewind' && preview.keeps_files && !preview.files.length : !preview.keeps_files)
    ? preview : null;
  const changesFiles = reviewed && reviewed.files.some(file => file.action !== 'absent');
  const copy = !keepFiles ? modalCopy[mode] : mode === 'redo' ? {
    ...modalCopy.redo, heading: 'Redo messages and keep files?',
    body: 'Restore the messages removed by Undo. Your files and current draft will stay unchanged.',
    title: 'Restore messages without changing files', confirm: 'Redo messages',
  } : {
    ...modalCopy.undo, heading: 'Undo messages and keep files?',
    body: 'This turn and all later messages will be removed. ' + undoAdvice,
    title: 'Remove messages without changing files', confirm: 'Undo messages',
  };
  const prompt = mode === 'undo' ? precedingPrompt : undefined;
  const Icon = copy.icon;
  const canReview = mode !== 'redo' && !reviewed && !preparing && !blocked && !busy && error !== REWIND_RECOVERY;
  const [painted, setPainted] = useState<SessionRewindPreview | null>(null);
  const disabled = busy || !reviewed || (keepFiles && reviewed !== painted);
  // Do not let an activation from the old review land on a new action
  // before its scope and count have painted, even on an instant response.
  useLayoutEffect(() => {
    setPainted(null);
    if (!keepFiles || !reviewed || busy) return;
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => setPainted(reviewed));
    });
    return () => cancelAnimationFrame(frame);
  }, [keepFiles, reviewed, busy]);

  useLayoutEffect(() => {
    // A checked review never moves focus to the destructive action.
    if (busy) panelRef.current?.focus();
    else cancelRef.current?.focus();
  }, [busy, preparing, error]);

  useLayoutEffect(() => {
    const handleWindowKeydown = (event: KeyboardEvent) => {
      const panel = panelRef.current;
      if (!panel || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!busy && !event.repeat) onCancel();
        return;
      }
      if (event.key !== 'Tab' || event.ctrlKey || event.metaKey || event.altKey) return;
      // WebKit may skip buttons after the focusable file list. Traverse
      // every enabled item so both review and cancellation remain reachable.
      const items = Array.from(panel.querySelectorAll<HTMLElement>('button:not([disabled]), [tabindex="0"]'));
      const index = items.findIndex(item => item === document.activeElement);
      const next = event.shiftKey ? (index <= 0 ? items.length - 1 : index - 1)
        : index + 1 >= items.length ? 0 : index + 1;
      event.preventDefault();
      (items[next] ?? panel).focus();
    };
    window.addEventListener('keydown', handleWindowKeydown, true);
    return () => window.removeEventListener('keydown', handleWindowKeydown, true);
  }, [busy, onCancel]);

  return (
    <div className="modal-backdrop" onMouseDown={event => {
      if (event.button === 0 && event.target === event.currentTarget && !busy) onCancel();
    }}>
      <div ref={panelRef} className="panel confirm-dialog delete-dialog rewind-dialog"
        role="alertdialog" aria-modal="true" aria-labelledby="rewind-message-title"
        aria-describedby={'rewind-message-desc rewind-message-footnote' + (reviewed ? ' rewind-message-count' : '')}
        tabIndex={-1}>
        <div className="delete-dialog-heading">
          <span className="delete-dialog-icon" aria-hidden="true"><AlertTriangle size={16} /></span>
          <h3 id="rewind-message-title">{prompt && !keepFiles ? `Undo from prompt #${prompt.number}?` : copy.heading}</h3>
        </div>
        <p id="rewind-message-desc">
          {prompt ? <>This removes prompt #{prompt.number} and all later messages, including {prompt.reports}{' '}
            {prompt.reports === 1 ? 'background report' : 'background reports'}. {undoAdvice}</> : copy.body}
          {keepFiles && mode === 'undo' && ' The original request will return to the composer as an unsent draft.'}
        </p>
        {reviewed && (
          <>
            <p className="rewind-count" role="status" id="rewind-message-count">
              {copy.count} {reviewed.removed_messages} saved {reviewed.removed_messages === 1 ? 'message' : 'messages'}.
              {!changesFiles && ' No files will change.'}
            </p>
            {!!reviewed.files.length && (
              <ul className="rewind-files" aria-label="Files in this project" role="list" tabIndex={busy ? -1 : 0}>
                {reviewed.files.map(({ path, action }) => (
                  <li key={path} data-action={action}>
                    <span>{fileAction[action]}</span>
                    <bdi>{path}</bdi>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
        <p id="rewind-message-footnote" className="delete-dialog-footnote">
          {mode === 'rewind'
            ? changesFiles ? REWIND_CONFIRM.footnote : 'This cannot be undone.'
            : changesFiles
              ? 'Only the files listed here will change. Any current edits in those files may be lost.'
              : 'No message will be sent.'}
          {replacesRedo && mode !== 'redo' && ' This will discard the previous Redo.'}
        </p>
        {blocked && !busy && <p className="muted workspace-busy rewind-busy" role="status">{blockedMessage}</p>}
        {error && <div className="error-banner workspace-inline-error delete-inline-error" role="alert">{error}</div>}
        {(busy || preparing) && <p className="muted workspace-busy" role="status">
          <Spinner size={13} /> {busy ? copy.working : keepFiles ? 'Checking saved messages…' : 'Checking saved messages and files…'}
        </p>}
        <div className="confirm-actions workspace-actions">
          <button ref={cancelRef} type="button" className="button" onClick={onCancel} disabled={busy}>
            {REWIND_CONFIRM.cancel}
          </button>
          {canReview && <button type="button" className="button" onClick={onReview}>Review again</button>}
          <button key={reviewed?.ticket ?? 'waiting'} type="button" className="button button-danger" disabled={disabled}
            onClick={() => { if (!disabled) onConfirm(); }}
            onKeyDown={event => {
              if ((event.repeat || event.nativeEvent.isComposing || event.keyCode === 229) &&
                  (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
            }}
            title={blocked && !busy ? blockedMessage : copy.title}>
            {busy ? <Spinner size={14} /> : <Icon size={14} aria-hidden="true" />}
            {busy ? copy.working : copy.confirm}
          </button>
          {mode === 'undo' && !keepFiles && onKeepFiles && !busy && !preparing && !blocked &&
            error !== REWIND_RECOVERY && (
            <button type="button" className="button" onClick={onKeepFiles}
              onKeyDown={event => {
                if ((event.repeat || event.nativeEvent.isComposing || event.keyCode === 229) &&
                    (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
              }}
              title="Review removing messages without changing your files">Keep files…</button>
          )}
        </div>
      </div>
    </div>
  );
}
