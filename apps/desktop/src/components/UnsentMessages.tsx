import { RotateCcw, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps } from 'react';
import { MAX_UNSENT_MEDIA_BYTES, MAX_UNSENT_MESSAGES, type UnsentMessage } from '../lib/sendRecovery';
import { attachmentChoices } from '../lib/attachmentMentions';
import { attachmentKind, isPendingContext, MAX_ATTACHMENT_COUNT, type PendingAttachment } from '../lib/attachments';
import { formatFileSize } from '../lib/files';
import { composePromptWithQuotes } from '../lib/messageQuotes';
import { isDetachedExcerpt } from '../lib/sourceCommentQuotes';
import type { QueuedFiles } from '../lib/queuedFiles';
import { editableHold, type HeldEditor } from '../lib/heldEdit';
import { MAX_DRAFT_LENGTH } from '../lib/drafts';
import { watchVisibility, windowVisible } from '../lib/visibility';

interface Props {
  queued?: QueuedFiles;
  keepForReview?: (item: QueuedFiles) => void;
  messages: readonly UnsentMessage[];
  locked: boolean;
  blocked: boolean;
  heldBlocked?: boolean;
  holdKey?: string;
  editor?: HeldEditor;
  busy?: boolean;
  fast: boolean;
  full: boolean;
  retaining: boolean;
  canAppend?: (message: UnsentMessage) => boolean;
  resolve: (message: UnsentMessage, restore: boolean | 'append', origin?: HTMLButtonElement) => boolean;
  returnFocus: () => void;
}

/** The parent keys each held action to a single editor revision. A click
 * that began on a retired tray must not operate on its replacement. */
export function HeldControl({ guard = true, onClick, ...props }: ComponentProps<'button'> & { guard?: boolean }) {
  const armed = useRef(false);
  useEffect(() => {
    if (!guard || props.disabled) return;
    const cancel = () => { armed.current = false; };
    window.addEventListener('blur', cancel);
    const unwatch = watchVisibility(cancel);
    return () => {
      cancel();
      window.removeEventListener('blur', cancel);
      unwatch();
    };
  }, [guard, props.disabled]);
  if (!guard) return <button type="button" {...props} onClick={onClick} />;
  return <button type="button" {...props}
    onPointerDown={event => {
      armed.current = windowVisible() && event.isPrimary && !event.button && !event.ctrlKey && !event.altKey &&
        !event.shiftKey && !event.metaKey;
    }}
    onPointerCancel={() => { armed.current = false; }}
    onKeyDown={event => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      event.stopPropagation();
      if (event.repeat || event.ctrlKey || event.altKey || event.shiftKey || event.metaKey ||
          event.nativeEvent.isComposing || event.keyCode === 229) event.preventDefault();
    }}
    onClick={event => {
      const target = event.currentTarget;
      const activated = event.detail ? armed.current : target === document.activeElement;
      armed.current = false;
      if (activated && windowVisible() && !event.defaultPrevented && !event.button && event.detail < 2 &&
          !event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey && target.isConnected &&
          !target.closest('[hidden],[inert],[aria-hidden="true"]')) onClick?.(event);
    }} />;
}

// Use the same bounded, duplicate-aware labels and order as the composer.
// Only mount this list while the user is reviewing this particular tray.
function AttachmentList({ files }: { files: readonly PendingAttachment[] }) {
  const list = useRef<HTMLOListElement>(null);
  useLayoutEffect(() => {
    // Compact windows can otherwise expand the entire list below the fold.
    // Scroll just this bounded panel, leaving focus on the summary.
    const node = list.current;
    const panel = node?.closest<HTMLElement>('.unsent-messages');
    const summary = node?.previousElementSibling;
    if (!node || !panel || !summary) return;
    const view = panel.getBoundingClientRect();
    const shift = Math.min(summary.getBoundingClientRect().top - view.top,
      node.getBoundingClientRect().bottom - view.bottom);
    if (shift > 0 && view.height) panel.scrollTop += Math.ceil(shift * panel.clientHeight / view.height);
  }, []);
  if (!files.length || files.length > MAX_ATTACHMENT_COUNT) return null;
  return (
    <ol ref={list} className="unsent-attachments" aria-label="Attachments in order" tabIndex={0}>
      {attachmentChoices(files).map(({ attachment: file, label, position }) => {
        const safe = !/[\\/\p{Cc}\p{Cs}\p{Bidi_Control}]|^[\s\p{Cf}]*[a-z][a-z0-9+.-]*:/iu.test(file.name) &&
          /^[\p{L}\p{M}\p{N}._-]{1,100}$/u.test(label) && /[\p{L}\p{N}]/u.test(label);
        const kind = isPendingContext(file) && file.pasted ? 'Pasted text' : attachmentKind(file);
        return <li key={position}>
          <div>
            <bdi>{safe ? '@' + label : 'Attachment ' + position}</bdi>
            <span className="muted">
              {kind}{Number.isSafeInteger(file.size) && file.size > 0 && ' · ' + formatFileSize(file.size)}
            </span>
          </div>
        </li>;
      })}
    </ol>
  );
}

function Review({ message, queued, editor, holdKey }: {
  message: UnsentMessage; queued: boolean; editor?: HeldEditor; holdKey?: string;
}) {
  const [open, setOpen] = useState(false);
  const [error, setError] = useState('');
  const [, refresh] = useState(0);
  const details = useRef<HTMLDetailsElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const action = useRef<HTMLElement | null>(null);
  const edit = editor?.edits.current(message);
  const revision = edit?.revision;
  const canOpen = useMemo(() => open && !queued && message.heldForReview && editableHold(message),
    [message, open, queued]);
  const files = message.pendingAttachments.length;
  const quotes = message.quotes.length;
  const counts = files + (files === 1 ? ' attachment' : ' attachments') +
    ' · ' + quotes + (quotes === 1 ? ' quote' : ' quotes');

  useLayoutEffect(() => {
    const area = field.current;
    if (!open) return;
    if (edit && area) {
      area.setSelectionRange(edit.start, edit.end, edit.direction);
      area.scrollTop = edit.top;
    }
    const origin = action.current;
    if (!origin) return;
    action.current = null;
    const root = details.current;
    if (!root || (document.activeElement !== document.body && !root.contains(document.activeElement))) return;
    const next = area ?? root.querySelector<HTMLButtonElement>('.held-edit-open');
    next?.focus({ preventScroll: true });
    (area?.parentElement ?? next)?.scrollIntoView?.({ block: 'nearest' });
  }, [edit, open]);

  async function apply(origin: HTMLElement, change: 'open' | 'cancel' | 'save') {
    if (!editor?.available || !open || (action.current && change !== 'cancel') || field.current?.dataset.composing ||
        (edit && field.current?.value !== edit.value)) return;
    action.current = origin;
    setError('');
    const accepted = await editor.act(message, origin, change, edit, revision);
    if (accepted || action.current !== origin) return;
    action.current = null;
    if (origin.isConnected && details.current?.open) {
      setError('Could not verify this held message. Your text is unchanged.');
      if (origin === document.activeElement || document.activeElement === document.body) field.current?.focus();
    }
  }

  function remember(area: HTMLTextAreaElement, changed = false) {
    if (!editor || !edit || area !== field.current || (!changed && area.value !== edit.value)) return;
    if (!editor.edits.remember(message, edit, area.value, {
      start: area.selectionStart, end: area.selectionEnd, direction: area.selectionDirection, top: area.scrollTop,
    })) {
      area.value = edit.value;
      setError('The edit is too long or no longer available.');
      return;
    }
    if (changed) {
      action.current = null;
      setError('');
      refresh(value => value + 1);
    }
  }

  return (
    <details ref={details} onToggle={event => {
      if (!event.currentTarget.open) {
        action.current = null;
        setError('');
      }
      setOpen(event.currentTarget.open);
    }} onKeyDown={event => {
      if (!editor || !open || event.nativeEvent.isComposing || event.keyCode === 229) return;
      const modified = event.ctrlKey || event.metaKey || event.altKey;
      if (edit && event.key === 'Escape') {
        event.stopPropagation();
        event.preventDefault();
        if (!event.repeat && !modified && !event.shiftKey) void apply(event.target as HTMLElement, 'cancel');
      } else if (event.key === 'Tab' && !modified && !event.defaultPrevented) {
        // WebKit can otherwise skip buttons between native fields.
        const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>(
          'summary, [tabindex="0"], textarea:enabled, button:enabled',
        ));
        const i = controls.indexOf(event.target as HTMLElement);
        const next = controls[i + (event.shiftKey ? -1 : 1)];
        if (i >= 0 && next) {
          event.preventDefault();
          event.stopPropagation();
          next.focus();
        }
      }
    }}>
      <summary aria-description={counts}>
        {queued ? 'Review queued follow-up' : message.heldForReview ? 'Review held follow-up' : 'Review unsent message'}
        {edit && ' · Edit in progress'}
      </summary>
      {open && <>
        {message.heldForReview && files > 0 && <AttachmentList files={message.pendingAttachments} />}
        {message.heldForReview && quotes > 0
          ? <pre tabIndex={0} dir="auto">{composePromptWithQuotes(edit ? '' : message.draft, message.quotes)}</pre>
          : !edit && message.draft && <pre tabIndex={0} dir="auto">{message.draft}</pre>}
        <span className="muted">{counts}</span>
        {editor && (edit ? (
          <div className="held-edit">
            <textarea ref={field} aria-label="Edit held text" dir="auto" rows={2} readOnly={!editor.available}
              aria-invalid={!!edit.error}
              aria-description={edit.error || 'Only the held text changes. Attachments and quotes stay with the message.'}
              defaultValue={edit.value} maxLength={MAX_DRAFT_LENGTH}
              onChange={event => remember(event.currentTarget, true)}
              onBlur={event => remember(event.currentTarget)}
              onScroll={event => remember(event.currentTarget)}
              onSelect={event => remember(event.currentTarget)}
              onCompositionStart={event => { event.currentTarget.dataset.composing = 'true'; }}
              onCompositionEnd={event => { delete event.currentTarget.dataset.composing; }}
              onKeyDown={event => {
                if (event.nativeEvent.isComposing || event.keyCode === 229 || event.currentTarget.dataset.composing) {
                  event.stopPropagation();
                } else if (event.key !== 'Escape' && event.key !== 'Tab') {
                  event.stopPropagation();
                  if (event.key === 'Enter' && (event.ctrlKey || event.metaKey || event.altKey)) event.preventDefault();
                }
              }}
              onDrop={event => { event.preventDefault(); event.stopPropagation(); }}
              onPaste={event => {
                event.stopPropagation();
                const area = event.currentTarget;
                const length = area.value.length - area.selectionEnd + area.selectionStart;
                const clipboard = event.clipboardData;
                if (!clipboard?.getData || clipboard.files?.length || clipboard.getData('text/plain').length + length > MAX_DRAFT_LENGTH) {
                  event.preventDefault();
                  setError('Paste a shorter text selection without files.');
                }
              }}
            />
            <div>
              <HeldControl className="button button-quiet" key={'cancel/' + holdKey + '/' + revision}
                disabled={!editor.available} onClick={event => void apply(event.currentTarget, 'cancel')}>
                Cancel
              </HeldControl>
              <HeldControl className="button button-primary" key={'save/' + holdKey + '/' + revision}
                disabled={!editor.available || !!edit.error} onClick={event => void apply(event.currentTarget, 'save')}>
                Save changes
              </HeldControl>
            </div>
          </div>
        ) : canOpen && (
          <HeldControl className="button held-edit-open" key={'edit/' + holdKey} disabled={!editor.available}
            onClick={event => void apply(event.currentTarget, 'open')}>Edit text</HeldControl>
        ))}
        {(error || edit?.error) && <span className="held-edit-error" role="alert">{error || edit?.error}</span>}
      </>}
    </details>
  );
}

/** Keep the selected record by identity, including for repeated prompt text.
 * Labels, live announcements and closed disclosures never contain the draft. */
export function UnsentMessages({
  messages, locked, blocked, busy, heldBlocked, holdKey, editor, queued, keepForReview, fast, full, retaining, canAppend, resolve, returnFocus,
}: Props) {
  const [choice, choose] = useState<number>();
  // Keep the preview, status and cancellation bound to the same files.
  // Newer manual holds must not steal the scheduled row's selection.
  const automatic = queued && messages.includes(queued.held) ? queued : undefined;
  const active = automatic?.held ?? messages.find(message => message.sequence === choice) ?? messages[0];
  const card = useRef<HTMLDivElement>(null);
  const count = messages.length;
  const held = !!active?.heldForReview;
  const needsText = held && !active.pendingAttachments.length && !active.draft.trim() &&
    active.quotes.length > 0 && !active.quotes.some(isDetachedExcerpt);
  const manualEditor = held && !automatic ? editor : undefined;
  const editing = !!manualEditor?.edits.current(active);
  const unavailable = editing || blocked || (held && heldBlocked);
  const isNext = !!automatic;
  const append = held && !editing && !isNext && !busy && !locked && !heldBlocked && canAppend?.(active);
  return (
    <div className="unsent-messages" data-held={held || undefined} ref={card}>
      {(full || retaining) && <div className="unsent-limit muted" role="status">
        {retaining ? 'Keeping this draft until the send is accepted.'
          : 'Recovery limit reached (' + MAX_UNSENT_MESSAGES + ' messages or ' +
            MAX_UNSENT_MEDIA_BYTES / 1024 / 1024 + ' MiB). This draft stays until accepted.'}
      </div>}
      {active && <div className="composer-recovery unsent-card">
        <div>
          <div className="unsent-picker">
            <div role="status">
              <strong>{automatic?.phase === 'sending' ? 'Sending queued files' : automatic ? 'Sends after this turn'
                : count > 1 ? count + ' unsent messages' : held ? 'Held for review' : 'Unsent message'}</strong>
              {' · '}{held ? 'Lost on close or reload' :
                active.activeSessionId === null ? 'Until you leave this draft' : 'This window only'}
            </div>
            {automatic && automatic.phase !== 'sending' && (
              <HeldControl className="button" key={'hold-' + automatic.held.sequence}
                title="Cancel automatic sending and keep the draft here"
                onClick={() => { choose(automatic.held.sequence); keepForReview?.(automatic); }}>
                Hold instead
              </HeldControl>
            )}
            {count > 1 && <select
              className="settings-select"
              aria-label="Choose an unsent message"
              title={isNext ? 'Wait for delivery or hold the queued message to review other drafts' :
                'Choose an unsent message or type its number'}
              value={active.sequence}
              disabled={locked || isNext}
              onChange={event => { if (!isNext) choose(Number(event.currentTarget.value)); }}
            >
              {messages.map((row, index) => (
                <option key={row.sequence} value={row.sequence}>
                  {count - index}{automatic?.held === row ? ' · queued' : row.heldForReview ? ' · held' : ''}{index === 0 ? ' · newest' : index === count - 1 ? ' · oldest' : ''}
                </option>
              ))}
            </select>}
            {append && <HeldControl className="button" key={'append/' + active.sequence + '/' + holdKey}
              title="Keep the current draft first, then review the combined message"
              onClick={event => resolve(active, 'append', event.currentTarget)}>
              Append to draft
            </HeldControl>}
            {!isNext && <span className="unsent-actions" key={held ? active.sequence + '/' + holdKey : active.sequence}
              onKeyDown={event => {
                if (event.repeat && (event.key === 'Enter' || event.key === ' ')) {
                  event.preventDefault();
                  event.stopPropagation();
                }
              }}>
              <HeldControl guard={held} className="button" disabled={locked || unavailable}
                aria-label={held ? 'Restore held follow-up' : undefined} onClick={event => {
                  if (held && active.quotes.length) resolve(active, true, event.currentTarget);
                  else resolve(active, true);
                }}>
                <RotateCcw size={13} aria-hidden="true" /> Restore
              </HeldControl>
              <HeldControl guard={held} className="icon-button" disabled={locked || editing}
                aria-label={held ? 'Discard held follow-up' : 'Discard unsent message'}
                title={held ? 'Discard held follow-up' : 'Discard unsent message'}
                onMouseDown={event => {
                  if (held && !event.button && document.activeElement?.matches('.composer-input')) event.preventDefault();
                }}
                onClick={event => {
                  const focused = document.activeElement === event.currentTarget;
                  const keyboard = held && !event.detail;
                  if (resolve(active, false) && focused) {
                    queueMicrotask(() => {
                      if (document.activeElement !== document.body) return;
                      const undo = keyboard ? document.querySelector<HTMLElement>('[data-held-undo]:enabled') : null;
                      const target = undo ?? card.current?.querySelector<HTMLElement>('select, summary');
                      if (target) target.focus();
                      else returnFocus();
                    });
                  }
                }}>
                <X size={14} aria-hidden="true" />
              </HeldControl>
            </span>}
          </div>
          <Review key={active.sequence + '/' + isNext} message={active} queued={isNext}
            editor={manualEditor} holdKey={holdKey} />
          {isNext && automatic?.phase !== 'sending' &&
            <span className="muted">Stopping, switching chats or leaving this window keeps these files for review.</span>}
          {!isNext && !locked && <span className="muted">{editing ? 'Save or cancel the edit before restoring.'
            : needsText && busy ? 'Edit now or restore and add text after this turn.'
            : held && busy ? 'Wait for this turn to finish, then restore to review or send.'
            : append ? 'Append keeps your draft first. Review the result before sending.'
            : fast ? 'Turn off Fast mode before restoring.' : unavailable
            ? 'Finish or clear the current draft before restoring.'
            : needsText ? 'Restore and add text before sending.'
            : held && active.quotes.some(isDetachedExcerpt) ? 'Restore and check the saved excerpt before sending.'
            : 'Restore the earlier draft and its context to review before sending.'}</span>}
        </div>
      </div>}
    </div>
  );
}
