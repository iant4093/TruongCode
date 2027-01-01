// T23: compact "Queued (N)" strip above the composer. Lists the active
// session's follow-ups in send order with a one/two-line preview (full text in
// the tooltip), inline edit, reorder, remove, clear-all and an explicit
// "Send next" action for queues held after a manual Stop (or restored after a
// reload). Auto-drain after a naturally finished turn is orchestrated by App;
// this component is presentation + local edit state only.
import { memo, useEffect, useId, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent, MouseEvent, PointerEvent as ReactPointerEvent, Ref } from 'react';
import {
  ChevronDown,
  ChevronUp,
  Eye,
  ListOrdered,
  Pencil,
  Play,
  Search,
  SendHorizontal,
  Trash2,
  Undo2,
  X,
} from 'lucide-react';
import {
  MAX_QUEUE_PROMPT_LENGTH,
  canReturnToDraft,
  canSteerQueued,
  queuePreview,
  type QueuedPrompt,
  type QueueDirection,
} from '../lib/followups';
import { commandOverrideSummary } from '../lib/commands';
import type { ActiveSteer } from '../lib/steering';
import type { QueueSteer, Withdrawal } from '../lib/queueSteer';
import { copyToClipboard } from '../lib/clipboard';
import { QUEUE_EDIT_NOT_SAVED, queueEditContent, reviewableEdit, type QueueEdit, type QueueEditor } from '../lib/queueEdits';
import { useQueueDrag } from './QueueDrag';
import { firstPromptVisible, useQueueFocus, visibleQueueAction } from '../lib/queueFocus';
import { canReviewFromField, type ReviewFirstQueued } from '../lib/queueEnter';
import type { SelectQueued } from '../lib/queueSearch';
import { WithdrawSteer } from './PendingSteers';

const COMPACT_QUEUE = '(max-height: 560px)';
const EDIT_TOO_LONG = 'Prompt is too long to queue.';
const EDIT_EMPTY = 'Prompt cannot be empty.';
const SAVE_CONFLICT = {
  absent: 'This prompt is no longer in the saved queue.',
  text: 'The saved prompt changed.',
  queue: 'This queue changed.',
  other: 'Another queue changed.',
};

function keepComposerSelection(event: MouseEvent<HTMLButtonElement>) {
  if (event.button === 0 && document.activeElement?.matches('.composer-input')) event.preventDefault();
}

function reviewKeys(event: KeyboardEvent<HTMLElement>) {
  const modified = event.nativeEvent.isComposing || event.keyCode === 229 ||
    event.ctrlKey || event.metaKey || event.altKey;
  if ((event.key === 'Enter' || event.key === ' ') && (modified || event.repeat || event.shiftKey)) {
    event.preventDefault();
    event.stopPropagation();
  }
  // WebKit may otherwise skip both buttons. Tab can still leave either end.
  if (event.key !== 'Tab' || modified || event.defaultPrevented) return;
  const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('pre[tabindex="0"],textarea:enabled,button:enabled'))
    .filter(el => !el.closest('[hidden]'));
  const index = controls.findIndex(el => document.activeElement === el);
  const next = controls[index + (event.shiftKey ? -1 : 1)];
  if ((index >= 0 || event.target === event.currentTarget) && next) {
    event.preventDefault();
    event.stopPropagation();
    next.focus();
  }
}

export interface QueuedFollowUpsProps {
  items: readonly QueuedPrompt[];
  withSteers?: boolean;
  newThread?: boolean;
  /** A turn is running (the strip says it sends after this turn). */
  busy: boolean;
  /** The running turn is being cancelled (Stop in flight). */
  cancelling: boolean;
  /** Composer is locked (workspace resync / update in flight). */
  locked: boolean;
  paused?: boolean;
  reviewFirstQueued?: Ref<ReviewFirstQueued>;
  search?: { select: Ref<SelectQueued | null>; open: (anchor: HTMLElement | null) => void };
  steer?: {
    target: ActiveSteer | null;
    review?: QueueSteer;
    withdrawal?: { state: Withdrawal; disabled: boolean; request: () => void };
    open: (item: QueuedPrompt) => void;
    fromComposer?: (field: HTMLTextAreaElement) => boolean;
    cancel: () => void;
    confirm: () => void;
  };
  onRemove: (id: string, keyboard?: boolean) => void;
  onDraft?: (item: QueuedPrompt) => void;
  /** Validate + save an edited prompt; returns an error message or null. */
  editor?: QueueEditor;
  onEdit: (id: string, text: string, edit?: QueueEdit) => string | null;
  onMove: (id: string, direction: QueueDirection) => void;
  onReorder?: (item: QueuedPrompt, position: number) => void;
  reorderLocked?: boolean;
  onClear: (keyboard?: boolean) => void;
  onSendNext: (reviewed?: QueuedPrompt) => void;
}

// The label and pencil are one control with one Tab stop. Let the browser
// select text normally, but guard activation ourselves. WebKit also forwards
// a label click to its button after dragging to select text.
function previewLabel(target: EventTarget | null) {
  return target instanceof Element ? target.closest('[data-queue-text]')?.querySelector('label') : null;
}

function plainPreviewPress(event: MouseEvent | ReactPointerEvent | PointerEvent) {
  return !event.defaultPrevented && event.button === 0 &&
    !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey;
}

function previewAvailable(label: HTMLLabelElement, item: QueuedPrompt) {
  const button = label.control;
  const selected = window.getSelection();
  return button instanceof HTMLButtonElement && button.dataset.queueEdit === item.id &&
    button.closest('li') === label.closest('li') && visibleQueueAction(button) &&
    !label.closest('[hidden],[inert],[aria-hidden="true"]') && label.checkVisibility?.({ visibilityProperty: true }) !== false &&
    !label.closest('ol')?.querySelector('[data-queue-lifted]') &&
    (!selected || selected.isCollapsed || !selected.rangeCount || !selected.getRangeAt(0).intersectsNode(label));
}

const QueueLabel = memo(function QueueLabel({ item, check, editId }: {
  item: QueuedPrompt; check: boolean; editId: string;
}) {
  const context = item.quotePreview;
  const preview = queuePreview(context ? item.text.slice(context.offset) : item.text);
  const summary = commandOverrideSummary(item.overrides);
  const content = (
    <>
      {item.delivery && <strong>{item.sending ? 'Sending… ' : 'Unconfirmed · '}</strong>}
      {check ? (
        <pre className="followup-steer-preview" tabIndex={0} role="region"
          aria-label="First queued prompt">{item.text}</pre>
      ) : context ? <>
        <span className="followup-queue-question">{preview}</span>
        <span className="followup-queue-context">
          <span>{context.source}</span>
          {context.count > 1 && <span>+{context.count - 1} more</span>}
        </span>
      </> : preview}
      {summary !== null && (
        <span
          className="followup-queue-override"
          title={`Runs with: ${summary}`}
        >
          {' · '}
          {summary}
        </span>
      )}
    </>
  );
  // Keep the same measured node through the first-prompt visibility check.
  // Its focusable review region is separate from the edit label.
  return (
    <div
      className={'followup-queue-text' + (check ? ' is-checking' : context ? ' has-context' : '')}
      title={item.text}
      data-queue-text={preview}
    >
      {check ? content : <label htmlFor={editId}>{content}</label>}
    </div>
  );
});

export const QueuedFollowUps = memo(function QueuedFollowUps({
  items,
  withSteers,
  newThread,
  busy,
  cancelling,
  locked,
  paused,
  reviewFirstQueued,
  search,
  steer,
  onRemove,
  onDraft,
  editor,
  onEdit,
  onMove,
  onReorder,
  reorderLocked,
  onClear,
  onSendNext,
}: QueuedFollowUpsProps) {
  const rootRef = useRef<HTMLElement>(null);
  const toggleRef = useRef<HTMLButtonElement>(null);
  const listId = useId();
  const review = steer?.review;
  const reviewing = !!review && !review.delivery;
  const preview = useRef<HTMLPreElement>(null);
  const restoreSteer = useRef<QueuedPrompt | null>(null);
  const sourceField = useRef<HTMLTextAreaElement | null>(null);
  const restoreEdit = useRef<string | null>(null);
  const [compact, setCompact] = useState(() =>
    typeof window !== 'undefined' && !!window.matchMedia?.(COMPACT_QUEUE).matches);
  const [expanded, setExpanded] = useState(false);
  const editRef = useRef<HTMLTextAreaElement>(null);
  // IDs are only unique within one bucket. A replacement with the same
  // ID cannot inherit an editor opened for a previous immutable item.
  const [localItem, setLocalItem] = useState<QueuedPrompt | null>(null);
  const edit = editor?.resume;
  const full = edit?.draft.full;
  const questionOnly = edit?.questionStart !== undefined && !full;
  const editingItem = editor ? edit?.item ?? null : localItem;
  const editingId = editingItem && items.includes(editingItem) ? editingItem.id : null;
  const [draft, setDraft] = useState<{ item: QueuedPrompt; text: string }>();
  const editText = draft && draft.item === editingItem ? draft.text : edit?.draft.text ?? '';
  const offerReview = !!(edit && editor.review && busy && !cancelling && reviewableEdit(edit, editText));
  const focusEdit = useRef<QueuedPrompt | null>(null);
  const [editError, setEditError] = useState<string | null>(null);
  const unsaved = edit?.saveFailed && (!editError || editError === QUEUE_EDIT_NOT_SAVED);
  const editMessage = unsaved ? (editor?.conflict
    ? SAVE_CONFLICT[editor.conflict] + ' Copy your edit before reloading.'
    : QUEUE_EDIT_NOT_SAVED) : editError;
  const copying = useRef<QueueEdit | null>(null);
  const [resend, setResend] = useState<{ rows: typeof items; send: typeof onSendNext }>();
  const reviewButton = useRef<HTMLButtonElement>(null);
  const [inspecting, setInspecting] = useState<typeof items>();
  const returnToReview = useRef(false);
  const recovery = resend?.rows === items && resend.send === onSendNext && !locked && !busy &&
    !cancelling && !review && !editingId && items[0]?.delivery && !items[0].sending ? items[0] : undefined;
  const cancelResend = () => {
    returnToReview.current = true;
    setResend(undefined);
  };

  useLayoutEffect(() => {
    if (recovery) preview.current?.focus();
    else if (resend) setResend(undefined);
    else if (returnToReview.current) {
      returnToReview.current = false;
      if (document.activeElement === document.body) reviewButton.current?.focus();
    }
  }, [recovery, resend]);

  useLayoutEffect(() => {
    const original = restoreSteer.current;
    if (!original) return;
    if (review?.item === original) {
      if (reviewing || document.activeElement === document.body) {
        // Focus the actual text. Repeated Enter must never confirm a steer.
        preview.current?.focus({ preventScroll: true });
        preview.current?.closest('li')?.scrollIntoView?.({ block: 'nearest' });
      }
      return;
    }
    restoreSteer.current = null;
    const field = sourceField.current;
    sourceField.current = null;
    if (document.activeElement !== document.body || !items.includes(original)) return;
    if (field) {
      if (canReviewFromField(field)) field.focus({ preventScroll: true });
      return;
    }
    const buttons = rootRef.current?.querySelectorAll<HTMLButtonElement>('[data-queue-steer]');
    Array.from(buttons ?? []).find(button => button.dataset.queueSteer === original.id)?.focus();
  }, [review, reviewing, items]);

  // Keep an active editor and its selection mounted when the window
  // changes size. Short windows disclose the list above the toolbar.
  useLayoutEffect(() => {
    const query = window.matchMedia?.(COMPACT_QUEUE);
    if (!query) return;
    const pane = withSteers ? rootRef.current?.closest<HTMLElement>('.workbench-shell') : null;
    const resize = () => {
      // The queue shares its height with pending steers. Window media
      // queries alone miss zoom and a short transcript above the terminal.
      setCompact(query.matches || !!pane?.clientHeight && pane.clientHeight < 520);
      setExpanded(!!rootRef.current?.querySelector('.followup-queue-list:focus-within'));
    };
    resize();
    const observer = pane && typeof ResizeObserver !== 'undefined' ? new ResizeObserver(resize) : null;
    if (pane) observer?.observe(pane);
    query.addEventListener('change', resize);
    return () => {
      query.removeEventListener('change', resize);
      observer?.disconnect();
    };
  }, [withSteers]);

  useEffect(() => {
    if (!compact || !expanded || editingId !== null || reviewing) return;
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !rootRef.current?.contains(event.target)) setExpanded(false);
    };
    document.addEventListener('pointerdown', outside, true);
    return () => document.removeEventListener('pointerdown', outside, true);
  }, [compact, expanded, editingId, reviewing]);

  useLayoutEffect(() => {
    if (editingId === null) {
      setLocalItem(null);
      setDraft(undefined);
      setEditError(null);
      return;
    }
    const textarea = editRef.current;
    if (textarea === null) return;
    const opened = focusEdit.current === editingItem;
    if (opened) {
      focusEdit.current = null;
      textarea.focus();
    }
    if (edit) {
      // When returning to a parked draft, restore the selection without
      // stealing focus from the tab, composer or a blocking dialog.
      const { start, end, direction, top } = edit.draft;
      textarea.setSelectionRange(start, end, direction);
      if (!opened) textarea.scrollTop = top;
    } else if (opened) {
      const end = textarea.value.length;
      textarea.setSelectionRange(end, end);
    }
  }, [editingId, editingItem, edit, full]);

  // Chromium and WebKit can dispatch select on the field without React's
  // document selectionchange handler (e.g. a range set by assistive input).
  useLayoutEffect(() => {
    const field = editRef.current;
    if (!edit || !field) return;
    const saveRange = () => remember(field);
    field.addEventListener('select', saveRange);
    return () => field.removeEventListener('select', saveRange);
  }, [edit, editor, full]);

  // Restore in the same commit so the next Escape still belongs to the
  // queue. A removed item cannot transfer focus to a different prompt.
  useLayoutEffect(() => {
    const id = restoreEdit.current;
    if (id === null || editingId !== null) return;
    restoreEdit.current = null;
    const buttons = rootRef.current?.querySelectorAll<HTMLButtonElement>('[data-queue-edit]');
    Array.from(buttons ?? []).find((button) => button.dataset.queueEdit === id)?.focus();
  }, [editingId]);

  function beginEdit(item: QueuedPrompt) {
    const opened = editor?.start(item);
    if (editor && !opened) return;
    focusEdit.current = item;
    setExpanded(true);
    if (!editor) setLocalItem(item);
    setDraft({ item, text: opened?.draft.text ?? item.text });
    setEditError(null);
  }

  function remember(field: HTMLTextAreaElement) {
    if (edit && field === editRef.current && edit.draft.full === full) editor?.remember(edit, {
      text: field.value, start: field.selectionStart, end: field.selectionEnd,
      direction: field.selectionDirection, top: field.scrollTop, full,
    });
  }

  function editFullText() {
    if (!editor || !edit || locked || edit.draft.full || edit.draft.text !== editText ||
        edit.questionStart === undefined) return;
    const content = queueEditContent(edit);
    if (!content) return;
    const { start, end, direction } = edit.draft;
    const next = {
      text: content.text, full: true as const, direction, top: 0,
      start: start + edit.questionStart, end: end + edit.questionStart,
    };
    if (!editor.remember(edit, next)) return;
    focusEdit.current = edit.item;
    setDraft({ item: edit.item, text: next.text });
    setEditError(null);
  }

  function closeEdit(id: string, saved = false) {
    if (!saved && edit && !editor?.cancel(edit)) return;
    setLocalItem(null);
    setDraft(undefined);
    setEditError(null);
    restoreEdit.current = id;
  }

  function saveEdit(id: string) {
    if (locked || id !== editingId) return;
    const text = editText.trim();
    if (text.length === 0) {
      setEditError(EDIT_EMPTY);
      return;
    }
    if (text.length > MAX_QUEUE_PROMPT_LENGTH) {
      setEditError(EDIT_TOO_LONG);
      return;
    }
    const error = edit ? onEdit(id, editText, edit) : onEdit(id, editText);
    if (error !== null) {
      setEditError(error);
      return;
    }
    closeEdit(id, true);
  }

  async function copyEdit(button: HTMLButtonElement) {
    const field = editRef.current;
    if (!edit?.saveFailed || !editor?.canCopy?.(edit) || copying.current === edit || !field ||
        !editText || locked || edit.draft.text !== editText || field.value !== editText ||
        field.dataset.composing || !visibleQueueAction(button)) return;
    button.focus({ preventScroll: true });
    const draft = edit.draft;
    const current = (fallback?: HTMLTextAreaElement) => document.activeElement === (fallback ?? button) &&
      visibleQueueAction(button) && editRef.current === field && field.isConnected && !field.readOnly &&
      !field.dataset.composing && !field.closest('[hidden],[inert],[aria-hidden="true"]') &&
      field.value === editText && edit.draft === draft && draft.full === full && draft.text === editText &&
      !!editor.canCopy?.(edit);
    copying.current = edit;
    // Copy exactly the editor, never the implicit quote prefix or saved row.
    const copied = await copyToClipboard(editText, current, button, { exact: true });
    if (copying.current === edit) copying.current = null;
    if (current()) setEditError(copied ? 'Edit copied. Still unsaved.' : 'Could not copy. Select and copy the text manually.');
  }

  function saveAndReview() {
    const field = editRef.current;
    if (!offerReview || !edit || !editor?.review || locked || !field || field.dataset.composing ||
        field.value !== editText || field.closest('[hidden],[inert],[aria-hidden="true"]')) return;
    const result = editor.review(edit, editText);
    if (typeof result === 'string') {
      setEditError(result);
      field.focus({ preventScroll: true });
      return;
    }
    // Focus the preview, never its confirmation. Cancel should return to
    // the saved replacement's steering button, not the old edit control.
    restoreSteer.current = result;
    sourceField.current = null;
    setDraft(undefined);
    setEditError(null);
  }

  function handleEditKeyDown(event: KeyboardEvent<HTMLTextAreaElement>, id: string) {
    if ((event.key === 'Escape' || event.key === 'Enter') &&
        (event.nativeEvent.isComposing || event.keyCode === 229 || event.currentTarget.dataset.composing)) {
      event.stopPropagation();
      return;
    }
    if (event.key !== 'Escape' && event.key !== 'Enter') return;
    const modified = event.altKey || event.ctrlKey || event.metaKey || event.getModifierState('AltGraph');
    if (event.key === 'Escape') {
      event.stopPropagation();
      if (event.repeat || event.defaultPrevented || modified || event.shiftKey) return;
      event.preventDefault();
      closeEdit(id);
      return;
    }
    if (event.defaultPrevented) return;
    if (event.shiftKey && !modified && !event.repeat) return;
    event.preventDefault();
    event.stopPropagation();
    if (event.repeat) return;
    if (!modified) saveEdit(id);
    else if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
        !event.getModifierState('AltGraph') && document.activeElement === event.currentTarget) saveAndReview();
  }

  const editing = editingId !== null || reviewing || !!recovery;
  const visible = !compact || expanded || editing;
  const moveDisabled = locked || !!reorderLocked || !!review || editing || cancelling || !visible;
  const steerMove = useMemo(() => {
    const target = steer?.target;
    if (!target || !busy || cancelling || moveDisabled) return;
    return {
      canReview: (item: QueuedPrompt) => canSteerQueued(item, target.turn),
      review(item: QueuedPrompt) {
        if (!canSteerQueued(item, target.turn)) return;
        restoreSteer.current = item;
        steer.open(item);
      },
    };
  }, [steer, busy, cancelling, moveDisabled]);
  const drag = useQueueDrag(items, moveDisabled, onMove, onReorder, steerMove);
  const focus = useQueueFocus(rootRef, items, drag.pointerDrag);
  const previewPress = useRef<{
    item: QueuedPrompt; label: HTMLLabelElement; controller: AbortController; released: boolean;
  } | null>(null);
  function cancelPreview() {
    previewPress.current?.controller.abort();
    previewPress.current = null;
  }
  // A release must still belong to the queue and operation that was pressed.
  useLayoutEffect(() => () => {
    focus.invalidate();
    cancelPreview();
  }, [items, busy, moveDisabled, compact, expanded, inspecting, editor, steer, search,
    onSendNext, onRemove, onMove, onClear, onDraft, onEdit]);
  const browse = !editing && !locked;
  const canSendNext = !busy && !cancelling && !locked && !editing;
  const checkFirst = inspecting === items && canSendNext && visible;
  useLayoutEffect(() => {
    if (!checkFirst && inspecting) setInspecting(undefined);
  }, [checkFirst, inspecting]);
  function pressPreview(event: ReactPointerEvent<HTMLLIElement>, item: QueuedPrompt) {
    cancelPreview();
    const label = previewLabel(event.target);
    if (!label || moveDisabled || checkFirst || item.delivery || item.sending || !event.isPrimary ||
        !plainPreviewPress(event) || !previewAvailable(label, item)) return;
    const { clientX, clientY, pointerId } = event;
    const controller = new AbortController();
    const press = { item, label, controller, released: false };
    previewPress.current = press;
    const options = { capture: true, signal: controller.signal };
    const track = (next: PointerEvent) => {
      if (next.pointerId !== pointerId || previewLabel(next.target) !== label ||
          Math.hypot(next.clientX - clientX, next.clientY - clientY) > 4 ||
          (next.type === 'pointerup' && !plainPreviewPress(next))) cancelPreview();
      else if (next.type === 'pointerup') {
        press.released = true;
        // A release without a click must never authorize a later gesture.
        window.setTimeout(() => { if (previewPress.current === press) cancelPreview(); }, 0);
      }
    };
    window.addEventListener('pointermove', track, options);
    window.addEventListener('pointerup', track, options);
    for (const name of ['pointerdown', 'pointercancel', 'keydown', 'dragstart', 'scroll', 'resize']) {
      window.addEventListener(name, cancelPreview, options);
    }
    window.addEventListener('blur', cancelPreview, { signal: controller.signal });
    document.addEventListener('visibilitychange', cancelPreview, options);
  }

  function activatePreview(event: MouseEvent<HTMLLIElement>, item: QueuedPrompt) {
    const label = previewLabel(event.target);
    if (!label) return;
    const press = previewPress.current;
    cancelPreview();
    const plain = plainPreviewPress(event);
    event.preventDefault();
    if (plain && event.detail === 1 && press?.released && press.label === label && press.item === item &&
        !moveDisabled && !checkFirst && !item.delivery && !item.sending && previewAvailable(label, item)) {
      beginEdit(item);
    }
  }

  const sending = items.some(row => row.sending);
  const unconfirmed = items.some(row => row.delivery && !row.sending);
  const searchable = !!search && browse && !review && !cancelling && !sending && !checkFirst;
  useImperativeHandle<SelectQueued | null, SelectQueued | null>(search?.select, () => !searchable ? null : (choice, action) => {
    const { item, position } = choice;
    const root = rootRef.current;
    if (items[position - 1] !== item || !root?.isConnected ||
        root.closest('[inert],[hidden],[aria-hidden="true"]') || root.querySelector('[data-queue-lifted]')) return;
    if (action === 'edit') beginEdit(item);
    else if (busy && steer?.target && canSteerQueued(item, steer.target.turn)) {
      restoreSteer.current = item;
      steer.open(item);
    }
  });
  useImperativeHandle(reviewFirstQueued, () => field => {
    const first = items[0];
    const root = rootRef.current;
    if (!first || !busy || !browse || review || cancelling || sending || unconfirmed || !steer?.target ||
        !root?.isConnected || root.closest('[hidden],[inert],[aria-hidden="true"]') ||
        root.querySelector('[data-queue-lifted]') || !canSteerQueued(first, steer.target.turn) ||
        !steer.fromComposer?.(field)) return;
    restoreSteer.current = first;
    sourceField.current = field;
  });
  const sendNextTitle = busy
    ? unconfirmed ? 'Check delivery after this turn' : 'Sends after this turn'
    : cancelling
      ? 'Stopping the current turn…'
      : locked
        ? 'Refreshing workspace state…'
        : items[0]?.delivery ? 'Review before resending the first queued prompt' : 'Send the first queued prompt now';

  return (
    <section
      ref={rootRef}
      className={`followup-queue${compact ? ' is-compact' : ''}`}
      {...focus.handlers}
      tabIndex={browse ? 0 : -1}
      aria-description={browse ? 'Press Tab to browse prompt actions.' : undefined}
      onBlur={(event) => {
        if (compact && !editing && event.relatedTarget instanceof Node &&
            !event.currentTarget.contains(event.relatedTarget)) setExpanded(false);
      }}
      onKeyDown={(event) => {
        // WebKit can skip all of this region's buttons during native Tab
        // traversal. Keep one entry point and a natural exit at each end.
        if (event.key === 'Tab' && (browse || editingId !== null || event.target === event.currentTarget)) return reviewKeys(event);
        if (event.key !== 'Escape' || !visible || (!compact && !editing)) return;
        event.preventDefault();
        event.stopPropagation();
        if (event.nativeEvent.isComposing || event.keyCode === 229 || event.repeat ||
            event.altKey || event.metaKey || event.ctrlKey || event.shiftKey || event.getModifierState('AltGraph')) return;
        if (recovery) cancelResend();
        else if (reviewing) steer?.cancel();
        else if (editingId !== null) closeEdit(editingId);
        else {
          setExpanded(false);
          toggleRef.current?.focus();
        }
      }}
      aria-label="Queued follow-ups"
      data-testid="followup-queue"
    >
      <div className="followup-queue-head" data-steer-drop={drag.steerDrop}>
        {drag.steerDrop && <span className="queue-steer-drop" aria-hidden="true">Drop to review steering this turn</span>}
        {compact && (
          <button
            ref={toggleRef}
            type="button"
            className="followup-queue-action followup-queue-toggle"
            aria-label={visible ? 'Collapse queued prompts' : 'Expand queued prompts'}
            aria-expanded={visible}
            aria-controls={listId}
            disabled={editing}
            onClick={() => setExpanded(!visible)}
          >
            {visible ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronUp size={14} aria-hidden="true" />}
          </button>
        )}
        <span className="followup-queue-title" role="status" aria-live="polite">
          <ListOrdered size={13} strokeWidth={1.8} aria-hidden="true" />
          <span className="followup-queue-count">{paused || editingId !== null || unconfirmed ? 'Paused' : 'Queued'} ({items.length})</span>
        </span>
        {review?.delivery || sending ? (
          <span className="followup-queue-note" role="status">Waiting for delivery…</span>
        ) : unconfirmed ? (
          <span className="followup-queue-note" role="status">Delivery unconfirmed</span>
        ) : editingId !== null ? (
          <span className="followup-queue-note" role="status">
            {paused ? 'Choose Send next after editing' : 'Paused while editing'}
          </span>
        ) : paused ? (
          <span className="followup-queue-note" role="status">Queue paused</span>
        ) : busy && !cancelling && (
          <span className="followup-queue-note">Sends after this turn</span>
        )}
        <div className="followup-queue-head-actions">
          {search && (
            <button type="button" className="followup-queue-action followup-queue-search" disabled={!searchable}
              aria-label="Search queued prompts" title="Search queued prompts" aria-haspopup="dialog"
              onClick={event => { if (!rootRef.current?.querySelector('[data-queue-lifted]')) search.open(event.currentTarget); }}>
              <Search size={13} aria-hidden="true" />
            </button>
          )}
          {!busy && (
            <button
              type="button"
              className="followup-queue-action followup-queue-send-next"
              ref={reviewButton}
              aria-describedby={checkFirst ? listId + '-check' : undefined}
              onClick={(event) => {
                if (!canSendNext || !items[0]) return;
                if (items[0].delivery) setResend({ rows: items, send: onSendNext });
                else if (!firstPromptVisible(drag.list.current, items[0])) {
                  // A scrolled or compact queue can hide the actual recipient
                  // of Send next. Reveal that prompt, with no deferred send.
                  setExpanded(true);
                  setInspecting(items);
                  if (drag.list.current) drag.list.current.scrollTop = 0;
                  event.currentTarget.focus({ preventScroll: true });
                } else {
                  setInspecting(undefined);
                  onSendNext();
                }
              }}
              disabled={!canSendNext}
              title={sendNextTitle}
              aria-label={items[0]?.delivery ? 'Review unconfirmed queued prompt' : 'Send next queued prompt'}
            >
              {items[0]?.delivery ? <Eye size={13} aria-hidden="true" />
                : <Play size={11} fill="currentColor" aria-hidden="true" />}
              <span>{items[0]?.delivery ? 'Review' : 'Send next'}</span>
            </button>
          )}
          <button
            type="button"
            className="followup-queue-action followup-queue-clear"
            onMouseDown={keepComposerSelection}
            onClick={event => onClear(event.detail === 0)}
            disabled={locked || editing}
            title="Remove all queued prompts"
            aria-label="Clear queued prompts"
          >
            <Trash2 size={12} strokeWidth={1.8} aria-hidden="true" />
            <span>Clear</span>
          </button>
        </div>
      </div>
      {checkFirst && <div id={listId + '-check'} className="followup-queue-check" role="status">
        Check the first prompt, then choose Send next.
      </div>}
      {visible && drag.help}
      <ol ref={drag.list} id={listId} className={reviewing || recovery ? 'followup-queue-list has-steer-review' : 'followup-queue-list'} hidden={!visible}>
        {visible && items.map((item, index) => {
          if (reviewing && review.item !== item) return null;
          if (recovery) {
            if (recovery !== item) return null;
            const summary = commandOverrideSummary(item.overrides);
            return (
              <li key={'resend:' + item.id} className="followup-queue-row is-reviewing" data-queue-item={item.id}
                onKeyDown={reviewKeys}>
                <div id={listId + '-destination'} className="followup-steer-destination">
                  <strong>{newThread
                    ? 'Check your chats. Resending starts a new chat.'
                    : 'Check the chat to avoid sending twice.'}</strong>
                  {summary && <span title={summary}>{summary}</span>}
                </div>
                <pre ref={preview} tabIndex={0} className="followup-steer-preview" role="region"
                  aria-label="Full unconfirmed message" aria-describedby={listId + '-destination'}>{item.text}</pre>
                <div className="followup-queue-edit-actions">
                  <button type="button" className="button button-quiet" onClick={cancelResend}>Cancel</button>
                  <button type="button" className="button button-primary" aria-describedby={listId + '-destination'}
                    onClick={event => {
                      if (event.detail > 1) return;
                      setResend(undefined);
                      onSendNext(item);
                    }}>Resend</button>
                </div>
              </li>
            );
          }
          const isEditing = editingId === item.id;
          const position = index + 1;
          if (steer && review?.item === item) {
            const { turn, agent, model } = review.target;
            return (
              <li key={item.id} className="followup-queue-row is-reviewing" data-queue-item={item.id}
                onKeyDown={reviewKeys}>
                <div id={listId + '-destination'} className="followup-steer-destination">
                  <strong title={review.title}>{review.title}</strong>
                  <span title={model + ' · ' + agent}>{model} · {agent}</span>
                  <span title={turn.turn_id}>Turn {turn.turn_id.slice(0, 8)}</span>
                </div>
                <pre ref={preview} tabIndex={0} className="followup-steer-preview" role="region"
                  aria-label={'Full queued prompt ' + position} aria-describedby={listId + '-destination'}>{item.text}</pre>
                {reviewing ? (
                  // The row persists through cancellation. Never reuse an
                  // ordinary row control as the next confirmation button.
                  <div key="steer-controls" className="followup-queue-edit-actions">
                    <button type="button" className="button button-quiet" onClick={steer.cancel}>Cancel</button>
                    <button type="button" className="button button-primary" disabled={locked || !busy || cancelling}
                      aria-describedby={listId + '-destination'} onClick={(event) => {
                        if (event.detail <= 1) steer.confirm();
                      }}>Steer this turn</button>
                  </div>
                ) : steer.withdrawal ? (
                  <WithdrawSteer queued withdrawal={steer.withdrawal.state} onWithdraw={steer.withdrawal.request}
                    disabled={steer.withdrawal.disabled || !busy || cancelling} />
                ) : <span role="status">Waiting for this turn to apply the message…</span>}
              </li>
            );
          }
          if (isEditing) {
            return (
              <li
                key={item.id}
                className="followup-queue-row is-editing"
                data-queue-item={item.id}
              >
                <textarea
                  key={full ? 'full' : 'prompt'}
                  ref={editRef}
                  className="followup-queue-edit-input"
                  aria-label={`Edit queued prompt ${position}`}
                  aria-describedby={[questionOnly && listId + '-context', editMessage && listId + '-error']
                    .filter(Boolean).join(' ') || undefined}
                  aria-description={offerReview ? 'Alt+Enter saves and opens a review for this turn. Confirm separately to send.' : undefined}
                  aria-keyshortcuts={offerReview ? 'Alt+Enter' : undefined}
                  value={editText}
                  rows={2}
                  spellCheck={false}
                  readOnly={locked}
                  onCompositionStart={event => { event.currentTarget.dataset.composing = 'true'; }}
                  onCompositionEnd={event => { delete event.currentTarget.dataset.composing; }}
                  onBlur={event => remember(event.currentTarget)}
                  onScroll={event => remember(event.currentTarget)}
                  onChange={(event) => {
                    focus.invalidate();
                    remember(event.currentTarget);
                    setDraft({ item, text: event.currentTarget.value });
                    if (editError !== null) setEditError(null);
                  }}
                  onKeyDown={(event) => handleEditKeyDown(event, item.id)}
                />
                <div className="followup-queue-edit-actions">
                  {questionOnly && item.quotePreview && (
                    <div className="followup-queue-edit-context">
                      <span id={listId + '-context'} title={item.quotePreview.source}>
                        {item.quotePreview.count === 1 ? '1 quote kept' : item.quotePreview.count + ' quotes kept'}
                      </span>
                      <button type="button" className="button button-quiet" disabled={locked}
                        title="Include the quotes and comments in the editor" onClick={editFullText}>
                        Edit full text
                      </button>
                    </div>
                  )}
                  {editMessage !== null && (
                    <span id={listId + '-error'} className="followup-queue-error" role="alert">
                      {editMessage}
                    </span>
                  )}
                  {edit?.saveFailed && editor?.canCopy && (
                    <button type="button" className="button button-quiet followup-queue-edit-copy"
                      title="Copy exactly the text in the editor" disabled={locked || !editText}
                      onClick={event => void copyEdit(event.currentTarget)}>
                      Copy edit
                    </button>
                  )}
                  <button
                    type="button"
                    className="button followup-queue-edit-cancel"
                    disabled={locked}
                    onClick={() => closeEdit(item.id)}
                  >
                    Cancel
                  </button>
                  {offerReview && (
                    <button type="button" className="button button-quiet followup-queue-edit-review"
                      title="Save and review for this turn · Alt+Enter · Confirm separately to send"
                      onClick={saveAndReview} disabled={locked}>
                      Save and review
                    </button>
                  )}
                  <button
                    type="button"
                    className="button button-primary followup-queue-edit-save"
                    onClick={() => saveEdit(item.id)}
                    disabled={locked || editText.trim().length === 0}
                    title="Save · Enter"
                  >
                    Save
                  </button>
                </div>
              </li>
            );
          }
          return (
            <li
              key={item.id}
              className="followup-queue-row"
              data-queue-item={item.id}
              data-queue-index={index}
              onPointerDown={event => pressPreview(event, item)}
              onClick={event => activatePreview(event, item)}
              {...drag.rowProps(index)}
            >
              {drag.handle(index)}
              <QueueLabel item={item} check={checkFirst && index === 0} editId={listId + '-edit-' + index} />
              <div className="followup-queue-row-actions">
                {steer?.target && busy && !cancelling && canSteerQueued(item, steer.target.turn) && (
                  <button type="button" className="followup-queue-icon followup-queue-steer"
                    data-queue-steer={item.id} title="Review and steer this turn"
                    aria-label={`Review queued prompt ${position} to steer this turn`} disabled={locked || editing}
                    onMouseDown={keepComposerSelection}
                    onClick={(event) => {
                      if (event.detail > 1) return;
                      restoreSteer.current = item;
                      steer.open(item);
                    }}>
                    <SendHorizontal size={13} aria-hidden="true" />
                    <span>Steer</span>
                  </button>
                )}
                <button
                  type="button"
                  className="followup-queue-icon followup-queue-move-up"
                  aria-label={`Move queued prompt ${position} up`}
                  title="Move up"
                  disabled={moveDisabled || index === 0}
                  onMouseDown={keepComposerSelection}
                  onClick={event => drag.move(event.currentTarget, index, 'up')}
                >
                  <ChevronUp size={13} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  className="followup-queue-icon followup-queue-move-down"
                  aria-label={`Move queued prompt ${position} down`}
                  title="Move down"
                  disabled={moveDisabled || index === items.length - 1}
                  onMouseDown={keepComposerSelection}
                  onClick={event => drag.move(event.currentTarget, index, 'down')}
                >
                  <ChevronDown size={13} aria-hidden="true" />
                </button>
                {onDraft && canReturnToDraft(item) && (
                  <button
                    type="button"
                    className="followup-queue-icon followup-queue-draft"
                    aria-label={`Move queued prompt ${position} to draft`}
                    title="Move to draft and pause the remaining queue"
                    disabled={moveDisabled}
                    onMouseDown={keepComposerSelection}
                    onKeyDown={event => {
                      if (event.key !== 'Enter' && event.key !== ' ') return;
                      event.preventDefault();
                      event.stopPropagation();
                      onDraft(item);
                    }}
                    onClick={() => onDraft(item)}
                  >
                    <Undo2 size={13} aria-hidden="true" />
                    <span>Move to draft</span>
                  </button>
                )}
                <button
                  type="button"
                  className="followup-queue-icon followup-queue-edit"
                  id={listId + '-edit-' + index}
                  data-queue-edit={item.id}
                  aria-label={`Edit queued prompt ${position}`}
                  title="Edit queued prompt"
                  disabled={locked || editing}
                  onMouseDown={keepComposerSelection}
                  onClick={() => beginEdit(item)}
                >
                  <Pencil size={12} strokeWidth={1.8} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  className="followup-queue-icon followup-queue-remove"
                  aria-label={`Remove queued prompt ${position}`}
                  title="Remove from queue"
                  disabled={locked || editing}
                  onMouseDown={keepComposerSelection}
                  onClick={event => onRemove(item.id, event.detail === 0)}
                >
                  <X size={13} strokeWidth={1.9} aria-hidden="true" />
                </button>
              </div>
            </li>
          );
        })}
      </ol>
    </section>
  );
});
