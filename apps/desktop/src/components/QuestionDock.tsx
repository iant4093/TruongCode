// T43 — the agent question dock.
//
// Rendered above the composer in the workbench while the agent is blocked on
// the desktop `question` tool. Multi-question requests use a numbered tab
// strip and review step. Radio options for single-select, checkboxes
// for multi-select, an always-available "Other…" text input when the question
// allows custom answers (OpenCode adds "Type your own answer" automatically),
// inline required/validation errors, Submit and Skip. The host validates the
// same rules again; the dock validates first so a user never sends a round trip
// for an empty answer.
//
// Focus: start on the first choice or custom input when it fits with the
// prompt. Otherwise start on the scrollable prompt. Escape is owned by App's global
// keydown handler: while a question is pending Escape never stops the turn;
// the explicit Skip button is the only way to decline (Stop still cancels).
// The dock is not modal: the terminal, permission modal, find bar, model
// picker and other shell surfaces keep their own keyboard ownership.
//
// T69: the custom answer is a textarea (so a newline is possible) and Enter
// follows the persisted `questionSubmitKey` preference, mirroring OpenCode's
// `questionEnter`: Enter mode submits on Enter (Shift+Enter newline/select);
// ModEnter mode submits on ⌘Enter/Ctrl+Enter while plain Enter selects a
// focused option or adds a newline in the custom answer. Buttons keep their
// native Enter activation (Submit submits, Skip skips). In a multi-question
// form the submit shortcut advances to the next question or review first.
import { useLayoutEffect, useId, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { ChevronDown, ChevronLeft, ChevronUp, CircleHelp, Loader2 } from 'lucide-react';
import type { QuestionPage } from '../lib/questionDrafts';
import { chordFromEvent } from '../lib/keymap';
import { guardStopKey } from '../lib/sessionStop';
import { unconfirmed } from '../lib/mcpForm';
import { getContextMenuRequest, hideContextMenu } from './ContextMenu';
import { McpFormNotice, McpFormSource } from './McpForm';
import { QuestionReview, QuestionSteps } from './QuestionReview';
import type { PendingQuestion, QuestionAnswerInput, QuestionPrompt } from '../contract';
import { replyStatusMessage, type ReplyStatus } from '../lib/pendingReply';
import { questionSubmitKeyNote, type QuestionSubmitKey } from '../lib/preferences';
import {
  buildQuestionAnswers,
  emptyDrafts,
  draftsComplete,
  isPendingQuestionPayload,
  hasDisallowedControl,
  questionEnterAction,
  questionNavigation,
  questionProgress,
  questionTitle,
  selectOption,
  setCustomText,
  toggleListedChoices,
  toggleOther,
  validateQuestionDraft,
  type QuestionEnterTarget,
  type QuestionDraft,
} from '../lib/questions';

const blockedEdit = 'Invisible or control characters were blocked. Edit your answer or select an option to continue.';

export interface QuestionDockProps {
  pending: PendingQuestion;
  saved?: QuestionPage;
  obscured?: boolean;
  /** This fallback belongs to another chat while the visible one has no question. */
  background?: boolean;
  conflicted?: boolean;
  onReturn?: () => void;
  onDraft?: (page: QuestionPage) => void;
  /** Number of requests in the host queue, including this one. */
  pendingCount: number;
  /** A submit/skip command for this question is in flight. */
  busy: boolean;
  progress?: ReplyStatus;
  /** Last backend error for this question (shown inline). */
  error: string | null;
  onSubmit: (answers: QuestionAnswerInput[]) => void;
  onSkip: () => void;
  /** Present only for a verified running owner of this exact request. */
  onStop?: () => void;
  stopping?: boolean;
  /** Clear the backend error as soon as the user edits an answer. */
  onClearError?: () => void;
  /** T69: Enter mode (default) or Mod+Enter mode for submitting the form. */
  submitKey?: QuestionSubmitKey;
  /** T69: platform label for hints (`⌘` on macOS, `Ctrl` elsewhere); defaults from the UA. */
  isMac?: boolean;
  /** Only provided when the main window has the default Back binding. */
  canGoBack?: () => boolean;
}

function errorIdFor(questionIndex: number): string {
  return `question-${questionIndex}-error`;
}

/** Platform probe for the submit-key hint; App passes `isMac` explicitly. */
function detectMacPlatform(): boolean {
  try {
    return typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent || '');
  } catch {
    return false;
  }
}

function keepExternalFocus(root: HTMLElement | null) {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement) || root?.contains(active)) return false;
  if (active.matches('[role="tab"]:focus-visible') ||
      active.closest('[contenteditable="true"], .xterm, [role="dialog"]')) return true;
  if (active instanceof HTMLInputElement) return true;
  return active instanceof HTMLTextAreaElement && (active.value.length > 0 || active.dataset.composing === 'true');
}

// Scroll only the question pane. Revealing the native checkbox alone can
// leave the label or description cut off. Start oversized rows at the top.
function revealQuestionAnswer(target: HTMLElement) {
  const pane = target.closest<HTMLElement>('.question-panes');
  if (!pane || !target.isConnected || target !== document.activeElement ||
      target.closest('[hidden], [inert], [aria-hidden="true"]')) return;
  const item = target.closest('.question-option, .question-edit, .question-other-input');
  if (!item) return;
  const view = pane.getBoundingClientRect();
  const row = item.getBoundingClientRect();
  if (!view.height || !row.height) return;
  const zoom = (pane.offsetWidth && view.width / pane.offsetWidth) || 1;
  const room = view.height - row.height;
  if (room >= 0 && room < 4) {
    // At fractional zoom a full inset at either edge clips a just-fitting row.
    pane.scrollTop += Math.round((row.top - view.top - room / 2) / zoom);
  } else if (room < 0 || row.top < view.top + 2) {
    pane.scrollTop += Math.floor((row.top - view.top - 2) / zoom);
  } else if (row.bottom > view.bottom - 2) {
    pane.scrollTop += Math.ceil((row.bottom - view.bottom + 2) / zoom);
  }
}

function focusQuestionAnswer(target: HTMLElement) {
  if (!target.closest('.question-panes')) return target.focus();
  target.focus({ preventScroll: true });
  revealQuestionAnswer(target);
}

// A tall MCP form shares a scroll container with the chat input. A request
// can push the focused input out of view without a new focus event. When
// returning to the form, keep the trusted route and warning above the fields.
function watchFormFocus(root: HTMLElement) {
  const holder = root.closest<HTMLElement>('.composer-dock');
  if (!holder) return;
  let disposed = false;
  const reveal = () => {
    const active = document.activeElement;
    if (disposed || document.hidden || !root.isConnected || !holder.contains(root) ||
        !(active instanceof HTMLElement) || active.closest('.composer-dock') !== holder ||
        active.closest('[inert], [hidden], [aria-hidden="true"]')) return;
    const inForm = root.contains(active);
    if (!inForm && !active.matches('textarea.composer-input')) return;
    const view = holder.getBoundingClientRect();
    const box = (inForm ? root : active).getBoundingClientRect();
    if (!view.height || !box.height) return;
    let { top, bottom } = box;
    if (inForm && box.height > view.height) {
      const control = active.getBoundingClientRect();
      const source = root.querySelector('.mcp-form-source')?.getBoundingClientRect();
      top = control.top;
      bottom = control.bottom;
      if (source && Math.max(bottom, source.bottom) - Math.min(top, source.top) <= view.height) {
        top = Math.min(top, source.top);
        bottom = Math.max(bottom, source.bottom);
      }
    }
    const pad = Math.min(2, Math.max(0, (view.height - (bottom - top)) / 2));
    const delta = top < view.top + pad ? top - view.top - pad : Math.max(0, bottom - view.bottom + pad);
    const zoom = (holder.offsetWidth && view.width / holder.offsetWidth) || 1;
    if (delta) holder.scrollTop += Math.round(delta / zoom);
  };
  const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(reveal);
  resize?.observe(holder);
  resize?.observe(root);
  // A multiline draft may grow without resizing either the form or its holder.
  const composer = holder.querySelector('textarea.composer-input');
  if (composer) resize?.observe(composer);
  holder.addEventListener('focusin', reveal);
  window.addEventListener('resize', reveal);
  reveal();
  return () => {
    disposed = true;
    resize?.disconnect();
    holder.removeEventListener('focusin', reveal);
    window.removeEventListener('resize', reveal);
  };
}

// WebKit can skip all the buttons and checkboxes on native Tab. Move only
// between visible controls in this dock. The two ends still lead to the page.
function stepQuestionFocus(event: ReactKeyboardEvent<HTMLElement>) {
  const { currentTarget: root, target, nativeEvent: key } = event;
  if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || key.getModifierState('AltGraph') ||
      key.isComposing || key.keyCode === 229 || document.hidden || !root.isConnected ||
      !(target instanceof HTMLElement) || target !== document.activeElement || !root.contains(target)) return;
  // The trusted route can also be revisited from the active tab. An error
  // or review panel is a starting point only when it already has focus.
  const controls = Array.from(root.querySelectorAll<HTMLElement>(
    'button:enabled, input:enabled, textarea:enabled, .question-review-panel, .question-panes, ' +
      '.mcp-form-source, .question-dock-error',
  )).filter(item => (item === target || item.tabIndex >= 0 || item.matches('.mcp-form-source')) &&
    !item.closest('[hidden], [inert], [aria-hidden="true"], .question-other:only-of-type') &&
    item.checkVisibility?.({ visibilityProperty: true }) !== false);
  // Only the active question is visible. Its radio group takes one stop,
  // including when the user hasn't made a choice yet.
  const radios = controls.filter((item): item is HTMLInputElement =>
    item instanceof HTMLInputElement && item.type === 'radio');
  const radio = radios.find(item => item === target) ?? radios.find(item => item.checked) ?? radios[0];
  const stops = controls.filter(item => !(item instanceof HTMLInputElement) || item.type !== 'radio' || item === radio);
  const at = stops.indexOf(target);
  if (at < 0) return;
  const next = stops[at + (event.shiftKey ? -1 : 1)];
  if (!next) return;
  event.preventDefault();
  focusQuestionAnswer(next);
}

export function QuestionDock(props: QuestionDockProps) {
  if (props.conflicted) return <McpFormNotice conflict />;
  if ('mcp' in props.pending) {
    if (!isPendingQuestionPayload(props.pending)) return <McpFormNotice conflict />;
    // Unmount the entire editor, including hidden tabs, on handoff. Only
    // unconfirmed field drafts live outside of it.
    if (props.obscured) return null;
    if (props.background) return <McpFormNotice onReturn={props.onReturn} />;
  }
  return <QuestionEditor key={props.pending.id} {...props} />;
}

function QuestionEditor({
  pending,
  pendingCount,
  saved,
  obscured = false,
  background = false,
  onDraft,
  busy: replying,
  stopping = false,
  onStop,
  progress,
  error,
  onSubmit,
  onSkip,
  onClearError,
  submitKey = 'enter',
  isMac = detectMacPlatform(),
  canGoBack,
}: QuestionDockProps) {
  const mcp = pending.mcp;
  const busy = replying || stopping;
  const [page, setPage] = useState<QuestionPage>(() => {
    if (saved) return mcp ? unconfirmed(saved) : saved;
    return { drafts: emptyDrafts(pending), index: 0 };
  });
  const { drafts, index } = page;
  const [minimized, setMinimized] = useState(false);
  const [fieldErrors, setFieldErrors] = useState<Record<number, string>>({});
  const rootRef = useRef<HTMLElement | null>(null);
  const focusTab = useRef(false);
  const readyAt = useRef(0);
  const baseId = useId();
  const total = pending.questions.length;
  const multi = total > 1 || !!mcp;
  const review = multi && index === total;
  const recovering = progress && progress.phase !== 'sending';
  const decision = drafts[total - 1]?.selected[0];
  const decline = !!mcp && decision === 0;
  const share = !!mcp && review && decision === 1 && draftsComplete(pending, drafts) &&
    !Object.values(fieldErrors).includes(blockedEdit);
  const draft = drafts[index];
  const listed = useMemo(() => draft && toggleListedChoices(pending, index, draft), [pending, index, draft]);

  useLayoutEffect(() => {
    // A request can arrive while the user is still typing in the composer.
    // Give submit and numeric shortcuts a short pause unless they interact.
    readyAt.current = saved && !mcp ? 0 : performance.now() + 800;
    const previous = document.activeElement;
    const root = rootRef.current;
    return () => {
      // The edit menu lives in a portal and otherwise outlasts a withdrawn
      // question. A menu on the neighboring chat input has a different owner.
      const menu = getContextMenuRequest();
      if (menu?.menuId === 'edit-context-menu' && menu.anchor && root?.contains(menu.anchor)) hideContextMenu();
      if (previous instanceof HTMLElement && previous.isConnected &&
          (root?.contains(document.activeElement) || document.activeElement === document.body)) {
        previous.focus({ preventScroll: true });
      }
    };
  }, []);

  function focusQuestion(at: number, tab = false) {
    const root = rootRef.current;
    if (!root) return;
    const strip = root.querySelector<HTMLElement>('[aria-selected="true"]');
    strip?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    const pane = root.querySelector<HTMLElement>('.question-panes');
    if (pane) pane.scrollTop = 0;
    const field = root.querySelector('[data-question-index="' + at + '"]');
    const text = field?.querySelector('textarea');
    const input = field?.querySelector<HTMLInputElement>('input:checked') ?? field?.querySelector('input');
    const control = !pending.questions[at]?.options.length || drafts[at]?.other ? text ?? input : input;
    const target = tab ? strip : control ?? root.querySelector<HTMLElement>('.question-review-panel');
    if (!tab && pane && control) {
      // Don't focus an option beneath a long prompt or scroll past the
      // question before the user can read it. Return to saved answers directly.
      if (!drafts[at]?.selected.length && !drafts[at]?.custom && !drafts[at]?.other) {
        const view = pane.getBoundingClientRect();
        const item = control.closest('.question-option') ?? control;
        if (view.height && item.getBoundingClientRect().bottom > view.bottom + 1) {
          // After Edit or a page change the selected MCP tab precedes
          // the first answer. Leave the trusted source available above it.
          const reader = mcp ? strip : pane;
          reader?.focus({ preventScroll: true });
          return;
        }
      }
      return focusQuestionAnswer(control);
    }
    target?.focus({ preventScroll: true });
  }

  useLayoutEffect(() => {
    if (!minimized && !obscured && !keepExternalFocus(rootRef.current)) {
      if (mcp && readyAt.current && !focusTab.current) {
        // Never land directly in an untrusted text field on arrival.
        rootRef.current?.querySelector<HTMLElement>('.mcp-form-source')?.focus({ preventScroll: true });
      } else focusQuestion(index, focusTab.current);
    }
    focusTab.current = false;
  }, [index, minimized, obscured, background]);

  useLayoutEffect(() => {
    if (mcp && !minimized && !obscured && rootRef.current) return watchFormFocus(rootRef.current);
  }, [mcp, minimized, obscured]);

  useLayoutEffect(() => {
    if (mcp || minimized || obscured || typeof ResizeObserver === 'undefined') return;
    const pane = rootRef.current?.querySelector('.question-panes');
    if (!pane) return;
    const resize = new ResizeObserver(() => {
      const active = document.activeElement;
      if (active instanceof HTMLElement && pane.contains(active)) revealQuestionAnswer(active);
    });
    resize.observe(pane);
    return () => resize.disconnect();
  }, [mcp, minimized, obscured]);

  useLayoutEffect(() => {
    if (mcp && error && !obscured && !minimized && !keepExternalFocus(rootRef.current)) {
      const pane = rootRef.current?.querySelector('.question-panes');
      if (pane) pane.scrollTop = 0;
      rootRef.current?.querySelector<HTMLElement>('.question-dock-error')?.focus({ preventScroll: true });
    }
  }, [error]);

  function save(next: QuestionPage) {
    setPage(next);
    onDraft?.(mcp ? unconfirmed(next) : next);
  }

  function choose(at: number, tab = false) {
    if (busy || obscured || at < 0 || at > total) return;
    readyAt.current = 0;
    if (at === index) return focusQuestion(at, tab);
    focusTab.current = tab;
    const next = { drafts, index: at };
    save(mcp && at < total ? unconfirmed(next) : next);
  }

  function rejectEdit(at: number) {
    if (busy || obscured || minimized || at !== index) return;
    if (mcp) save(unconfirmed(page));
    setFieldErrors((current) => ({ ...current, [at]: blockedEdit }));
  }

  function updateDraft(index: number, next: QuestionDraft) {
    if (busy || obscured) return;
    if (next.other && hasDisallowedControl(next.custom)) return rejectEdit(index);
    const edited = { index: page.index, drafts: drafts.map((draft, i) => i === index ? next : draft) };
    save(mcp && index !== total - 1 ? unconfirmed(edited) : edited);
    setFieldErrors((current) => {
      if (!(index in current)) return current;
      const copy = { ...current };
      delete copy[index];
      return copy;
    });
    onClearError?.();
  }

  function advance() {
    if (busy) return;
    if (mcp && review) return;
    if (!multi || review) return submitDock();
    if (fieldErrors[index] === blockedEdit) return focusQuestion(index);
    const error = validateQuestionDraft(pending.questions[index], drafts[index]);
    if (error) {
      setFieldErrors((current) => ({ ...current, [index]: error }));
      focusQuestion(index);
      return;
    }
    choose(index + 1);
  }

  function submitDock() {
    if (busy || obscured || minimized) return;
    if (mcp && !share) return;
    // A rejected edit leaves a potentially valid *older* draft. Do not
    // submit it in response to a trailing Enter or a jump to review.
    const blocked = drafts.findIndex((_, i) => fieldErrors[i] === blockedEdit);
    if (blocked >= 0) return choose(blocked);
    const result = buildQuestionAnswers(pending, drafts);
    if (!result.ok) {
      // Mark every incomplete question and reveal the first one.
      const errors: Record<number, string> = {};
      pending.questions.forEach((prompt, i) => {
        const error = validateQuestionDraft(prompt, drafts[i]);
        if (error !== null) errors[i] = error;
      });
      setFieldErrors(errors);
      choose(result.index);
      return;
    }
    setFieldErrors({});
    if (mcp) save(unconfirmed(page));
    onSubmit(result.answers);
  }

  function handleSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!mcp) submitDock();
  }

  /**
   * T69: Enter handling for the whole form. `questionEnterAction` holds the
   * mode rules; this only maps the DOM target and performs the action.
   */
  function handleFormKeyDown(event: ReactKeyboardEvent<HTMLFormElement>) {
    if (mcp && (event.key === 'Enter' || event.key === ' ') &&
        (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) &&
        !(event.target instanceof HTMLTextAreaElement)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (mcp && review && (event.key === 'Enter' || event.key === ' ') &&
        (event.ctrlKey || event.altKey || event.shiftKey || event.metaKey)) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (obscured || minimized || event.defaultPrevented || event.nativeEvent.isComposing ||
        event.nativeEvent.keyCode === 229) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    if (!target || target.closest('[hidden], [inert]')) return;
    let kind: QuestionEnterTarget = 'other';
    if (target instanceof HTMLTextAreaElement) kind = 'textarea';
    else if (
      target instanceof HTMLInputElement &&
      (target.type === 'radio' || target.type === 'checkbox')
    ) {
      kind = 'option';
    } else if (target.closest('button') !== null) {
      kind = 'button';
    }
    if (event.key === 'Tab') readyAt.current = 0;
    const shortcut = !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
    if (!mcp && target.classList.contains('question-panes')) {
      // Reading the question is not consent to choose an unseen answer.
      // A number or Down first reveals the option without activating it.
      if (event.key === 'Enter') event.preventDefault();
      const numeric = /^[1-9]$/.test(event.key);
      if (!shortcut || (!numeric && event.key !== 'ArrowDown') || busy || target !== document.activeElement) return;
      const field = target.querySelector('[data-question-index="' + index + '"]');
      const option = pending.questions[index]?.options.length
        ? field?.querySelectorAll<HTMLInputElement>('input:enabled')[numeric ? Number(event.key) - 1 : 0]
        : !numeric && field?.querySelector<HTMLTextAreaElement>('textarea:enabled');
      if (!option) return;
      event.preventDefault();
      if (event.repeat || (numeric && performance.now() < readyAt.current)) return;
      readyAt.current = 0;
      return focusQuestionAnswer(option);
    }
    const tab = target.getAttribute('role') === 'tab';
    if (shortcut && event.key === 'a' && target instanceof HTMLInputElement &&
        target.type === 'checkbox' && target.value !== 'other' && document.activeElement === target) {
      const button = target.closest('fieldset')?.querySelector<HTMLButtonElement>('.question-toggle-choices');
      if (button) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat && !busy && performance.now() >= readyAt.current) button.click();
        return;
      }
    }
    if (shortcut && (tab || kind === 'option')) {
      const controls = tab ? [] : Array.from(
        target.closest('fieldset')?.querySelectorAll<HTMLInputElement>('input') ?? [],
      );
      const at = tab ? index : controls.findIndex((input) => input === target);
      const next = questionNavigation(event.key, at, tab ? total + 1 : controls.length, tab);
      if (next !== undefined) {
        event.preventDefault();
        if (event.repeat || busy) return;
        if (tab) return choose(next, true);
        const numeric = /^[1-9]$/.test(event.key);
        if (numeric && performance.now() < readyAt.current) return;
        readyAt.current = 0;
        const option = controls[next];
        if (mcp) option.focus();
        else focusQuestionAnswer(option);
        if (numeric || (option.type === 'radio' && next !== at)) option.click();
        return;
      }
    }
    if (kind === 'button' && event.repeat && (event.key === 'Enter' || event.key === ' ')) {
      event.preventDefault();
      return;
    }
    const action = questionEnterAction({
      key: event.key,
      metaKey: event.metaKey,
      ctrlKey: event.ctrlKey,
      shiftKey: event.shiftKey,
      altKey: event.altKey,
      submitKey,
      target: kind,
    });
    if (action === 'submit') {
      event.preventDefault();
      if (!event.repeat && performance.now() >= readyAt.current) advance();
      return;
    }
    if (action === 'select') {
      // Plain/Shift+Enter on a focused radio or checkbox selects it without
      // submitting; a native click runs the same React change handler as a
      // pointer click (single-select replaces, multi-select toggles).
      event.preventDefault();
      if (!event.repeat && target instanceof HTMLInputElement) target.click();
    }
  }

  // Back belongs to the visible local questionnaire while it has focus.
  // Consume the boundary, protected and background forms, and repeats so
  // the matching history shortcut cannot move away from the question.
  const ownsBack = multi && !obscured && !minimized && canGoBack;
  const localBack = !mcp && !background && ownsBack;
  function handleDockKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
    if (event.key === 'Tab' && !obscured && !minimized) return stepQuestionFocus(event);
    const key = event.nativeEvent;
    const target = event.target;
    if (!ownsBack || event.defaultPrevented || !(target instanceof HTMLElement) ||
        document.activeElement !== target || !event.currentTarget.contains(target) ||
        target.closest('[hidden], [inert]') || key.getModifierState('AltGraph') ||
        /^(Dead|Process|Unidentified|Compose)$/.test(key.key) || chordFromEvent(key, isMac) !== 'Mod+[') return;
    event.preventDefault();
    event.stopPropagation();
    if (!event.repeat && !busy && index > 0 && localBack && localBack()) choose(index - 1);
  }

  function handleSkip() {
    if (busy || obscured || minimized) return;
    if (mcp) save(unconfirmed(page));
    onSkip();
  }

  const actionKey = submitKey === 'enter' ? 'Enter' : isMac ? '⌘Enter' : 'Ctrl+Enter';
  const alert = error && <p className="question-error question-dock-error" role="alert" tabIndex={mcp ? -1 : undefined}>{error}</p>;
  const toggleLabel = (minimized ? 'Expand ' : 'Minimize ') + (multi ? 'questions' : 'question');
  return (
    <section
      ref={rootRef}
      inert={obscured}
      onKeyDown={handleDockKeyDown}
      className={`question-dock${busy ? ' is-busy' : ''}`}
      data-question-dock
      data-question-multi={multi || undefined}
      data-mcp-form={!!mcp || undefined}
      aria-describedby={mcp && !minimized ? baseId + '-source' : undefined}
      data-minimized={minimized || undefined}
      data-question-id={pending.id}
      data-background={background || undefined}
      aria-label={mcp ? 'MCP form' : questionTitle(pending) + (background ? " from another chat" : " from the agent")}
      aria-busy={(busy && !recovering) || undefined}
    >
      <header className="question-dock-head">
        <div className="question-dock-heading">
          <span className="question-dock-icon" aria-hidden="true">
            <CircleHelp size={16} strokeWidth={1.8} />
          </span>
          <h2 className="question-dock-title">
            {mcp ? <>MCP <span className="mcp-form-word">form </span>· {mcp.transport === 'stdio' ? 'stdio' : 'Streamable HTTP'}</> : background
              ? <><span className="question-dock-kind">{questionTitle(pending)} from </span>another chat</>
              : questionTitle(pending)}
          </h2>
          {pendingCount > 1 && (
            <span className="question-dock-queue" aria-label={pendingCount + ' pending questions'}
              title="More questions are waiting after this one">
              {pendingCount}<span> pending</span>
            </span>
          )}
          <button type="button" className="question-toggle" disabled={busy}
            aria-controls={baseId + '-form'} aria-expanded={!minimized}
            aria-label={toggleLabel} title={toggleLabel}
            onKeyDown={(event) => {
              if (event.repeat && (event.key === 'Enter' || event.key === ' ')) event.preventDefault();
            }}
            onClick={(event) => {
              if (event.detail >= 2) return;
              if (mcp && !minimized) save(unconfirmed(page));
              setMinimized(!minimized);
            }}>
            {minimized ? <ChevronUp size={15} /> : <ChevronDown size={15} />}
          </button>
        </div>
        <p className="question-dock-sub">
          The agent is waiting for your answer before it continues.
        </p>
      </header>

      <form
        className="question-dock-form"
        id={baseId + '-form'}
        hidden={minimized}
        onSubmit={handleSubmit}
        onKeyDown={handleFormKeyDown}
        onClickCapture={() => { readyAt.current = 0; }}
        onInputCapture={() => { readyAt.current = 0; }}
        noValidate
      >
        {mcp && <McpFormSource origin={mcp} id={baseId + '-source'} />}
        {multi && <QuestionSteps
          baseId={baseId} pending={pending} drafts={drafts} index={index} busy={busy}
          onChoose={(at) => choose(at, true)}
        />}
        <div className="question-panes" tabIndex={!mcp && !review ? -1 : undefined}
          role={!mcp && !review ? 'group' : undefined}
          aria-label={!mcp && !review ? pending.questions[index]?.question : undefined}>
          {mcp && alert}
          {pending.questions.map((prompt, index) => (
            <div key={index} hidden={index !== page.index}
              role={multi ? 'tabpanel' : undefined} id={baseId + '-panel-' + index}
              aria-labelledby={multi ? baseId + '-step-' + index : undefined}>
              {(!mcp || index === page.index) && <QuestionField
                mcp={!!mcp}
                prompt={prompt}
                listed={index === page.index && !busy && !progress && !obscured && !minimized && !background &&
                  fieldErrors[index] !== blockedEdit ? listed : undefined}
                index={index}
                total={total}
                baseId={baseId}
                draft={drafts[index] ?? { selected: [], other: false, custom: '' }}
                error={fieldErrors[index] ?? null}
                busy={busy}
                onChange={(next) => updateDraft(index, next)}
                onInvalidEdit={() => rejectEdit(index)}
              />}
            </div>
          ))}
          {multi && (
            <div role="tabpanel" className="question-review-panel" tabIndex={-1} hidden={!review}
              id={baseId + '-panel-' + total} aria-labelledby={baseId + '-step-' + total}>
              {review && decline && <p className="question-hint">Declining sends no answers.</p>}
              {review && <QuestionReview pending={pending} drafts={drafts} busy={busy} onChoose={choose} />}
            </div>
          )}
        </div>

        {!mcp && alert}

        <div className="question-actions">
          {multi && !busy && (
            <button type="button" className="button button-quiet question-back"
              aria-label="Previous question" disabled={index === 0}
              aria-keyshortcuts={localBack && index > 0 ? (isMac ? 'Meta+[' : 'Control+[') : undefined}
              title={localBack && index > 0 ? 'Previous question · ' + (isMac ? '⌘[' : 'Ctrl+[') : undefined}
              onClick={(event) => { if (event.detail < 2) choose(index - 1); }}>
              <ChevronLeft size={15} aria-hidden="true" /><span>Back</span>
            </button>
          )}
          {multi && !review && !busy ? (
            <button type="button" key="advance" className="button button-primary question-next"
              onClick={(event) => { if (event.detail < 2) advance(); }}>
              {index + 1 < total ? 'Next' : 'Review'}
            </button>
          ) : mcp && !busy ? (
            <button type="button" key="mcp-decision" className="button button-primary question-submit"
              disabled={!decline && !share} aria-describedby={baseId + '-source'}
              aria-label={decline ? 'Decline' : total === 1 ? 'Send agreement' : 'Send answers'}
              onClick={(event) => {
                if (event.detail > 1 || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
                if (decline) handleSkip();
                else submitDock();
              }}>
              {decline ? 'Decline' : <>Send<span className="mcp-form-action-detail">{total === 1 ? ' agreement' : ' answers'}</span></>}
            </button>
          ) : (
            <button type="submit" key="submit" className="button button-primary question-submit" disabled={busy}
              onClick={(event) => { if (event.detail > 1) event.preventDefault(); }}>
              {busy ? (
                <>
                  <Loader2 size={14} className="spin" aria-hidden="true" />
                  {stopping ? 'Stopping…' : 'Sending…'}
                </>
              ) : (
                'Submit'
              )}
            </button>
          )}
          <button
            type="button"
            title="Continue without answering"
            className="button button-quiet question-skip"
            onClick={(event) => { if (event.detail < 2) handleSkip(); }}
            disabled={busy}
          >
            Skip
          </button>
          {onStop && (
            <button type="button" className="button button-quiet button-danger-quiet question-stop"
              title="Stop the turn asking this question (Ctrl+G)"
              aria-label="Stop the turn asking this question" aria-keyshortcuts="Control+G"
              disabled={busy || obscured || minimized}
              onKeyDown={event => {
                if (event.key !== 'Enter' && event.key !== ' ') return;
                event.stopPropagation();
                guardStopKey(event);
                if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) event.preventDefault();
              }}
              onClick={event => {
                if (!busy && !obscured && !minimized && event.detail < 2 &&
                    !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
                    event.currentTarget.isConnected && !event.currentTarget.closest('[hidden], [inert], [aria-hidden="true"]')) onStop();
              }}>
              Stop
            </button>
          )}
          {recovering ? (
            <>
              <button type="button" className="button button-quiet"
                disabled={progress.phase === 'checking'} onClick={progress.check}>
                Check status
              </button>
              <span className="question-actions-hint question-recovery" role="status">{replyStatusMessage(progress.phase)}</span>
            </>
          ) : (
            <>
              <span className="question-keys-hint" data-question-keys-hint>
                {mcp && review ? 'Review before sending' : multi ? actionKey + (review ? ' submits' : ' continues') : questionSubmitKeyNote(submitKey, isMac)}
              </span>
              <span className="question-actions-hint">
                Skip tells the agent to continue without these answers — the turn is not cancelled.
              </span>
            </>
          )}
        </div>
      </form>
    </section>
  );
}

/** Only change choices the user can see together. The question pane and
 * the enclosing composer can scroll independently in a short window. */
function listedChoicesVisible(button: HTMLButtonElement, count: number) {
  const pane = button.closest('.question-panes');
  const field = button.closest('fieldset');
  if (!button.isConnected || document.hidden || !pane || !field ||
      button.closest('[inert], [hidden], [aria-hidden="true"]')) return false;
  const view = pane.getBoundingClientRect();
  const outer = pane.closest('.composer-dock')?.getBoundingClientRect();
  const top = Math.max(0, view.top, outer?.top ?? 0) - 1;
  const bottom = Math.min(window.innerHeight, view.bottom, outer?.bottom ?? Infinity) + 1;
  const left = Math.max(0, view.left, outer?.left ?? 0) - 1;
  const right = Math.min(window.innerWidth, view.right, outer?.right ?? Infinity) + 1;
  const rows = field.querySelectorAll('.question-option:not(.question-other)');
  const prompt = field.querySelector('.question-text');
  return rows.length === count && !!prompt && [button, prompt, ...rows].every(item => {
    if (item.closest('[hidden], [inert], [aria-hidden="true"]')) return false;
    const box = item.getBoundingClientRect();
    return box.width > 0 && box.height > 0 && box.top >= top && box.bottom <= bottom &&
      box.left >= left && box.right <= right;
  });
}

function ListedChoicesButton({ count, clear, toggle }: {
  count: number;
  clear: boolean;
  toggle: () => void;
}) {
  const ref = useRef<HTMLButtonElement>(null);
  const [visible, setVisible] = useState(false);
  useLayoutEffect(() => {
    const button = ref.current;
    if (!button) return;
    const check = () => setVisible(listedChoicesVisible(button, count));
    const resize = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(check) : undefined;
    const containers = ['fieldset', '.question-panes', '.composer-dock'].map(selector => button.closest(selector));
    for (const item of containers) {
      if (!item) continue;
      resize?.observe(item);
      item.addEventListener('scroll', check);
    }
    window.addEventListener('resize', check);
    document.addEventListener('visibilitychange', check);
    check();
    return () => {
      resize?.disconnect();
      for (const item of containers) item?.removeEventListener('scroll', check);
      window.removeEventListener('resize', check);
      document.removeEventListener('visibilitychange', check);
    };
  }, [count]);
  return (
    <button ref={ref} type="button" className="question-toggle-choices"
      disabled={!visible} aria-keyshortcuts={visible ? 'A' : undefined}
      title={visible ? 'Press A on a listed option. Other stays unchanged.' : 'Show the question and all listed choices to use this action.'}
      onClick={event => {
        if (event.detail > 1 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey ||
            !listedChoicesVisible(event.currentTarget, count)) return;
        toggle();
      }}>
      {clear ? 'Clear choices' : 'Select all'}<kbd aria-hidden="true">A</kbd>
    </button>
  );
}

function QuestionField({
  mcp,
  listed,
  prompt,
  index,
  total,
  baseId,
  draft,
  error,
  busy,
  onChange,
  onInvalidEdit,
}: {
  mcp: boolean;
  listed?: QuestionDraft;
  prompt: QuestionPrompt;
  index: number;
  total: number;
  baseId: string;
  draft: QuestionDraft;
  error: string | null;
  busy: boolean;
  onChange: (next: QuestionDraft) => void;
  onInvalidEdit: () => void;
}) {
  const groupName = `question-${baseId}-${index}`;
  const errorId = errorIdFor(index);
  const customInputId = `${groupName}-custom`;
  const otherId = `${groupName}-other`;
  const customEnabled = prompt.custom !== false;

  return (
    <fieldset
      className={`question-item${error !== null ? ' has-error' : ''}`}
      data-question-index={index}
      aria-describedby={error !== null ? errorId : undefined}
    >
      <legend className="question-legend">
        {error !== null && (
          <span id={errorId} className="question-error" role="alert">
            {error}
          </span>
        )}
        {total > 1 && (
          <span className="question-progress" data-question-progress>
            {questionProgress(index, total)}
          </span>
        )}
        {prompt.header !== undefined && prompt.header.length > 0 && (
          <span className="question-header">{prompt.header}</span>
        )}
        <span className="question-text">{prompt.question}</span>
      </legend>
      {prompt.multiple && <p className="question-hint">
        {listed ? <span role="status">{draft.selected.length} of {prompt.options.length} listed choices selected</span>
          : 'Select all that apply'}
        {listed && <ListedChoicesButton count={prompt.options.length} clear={!listed.selected.length}
          toggle={() => onChange(listed)} />}
      </p>}

      <div className="question-options">
        {prompt.options.map((option, optionIndex) => {
          const id = `${groupName}-option-${optionIndex}`;
          const checked = draft.selected.includes(optionIndex);
          return (
            <label key={optionIndex} className="question-option" htmlFor={id}
              onClick={(event) => {
                // Dragging across a description must not activate its label.
                const selection = window.getSelection();
                if (event.detail && selection && !selection.isCollapsed &&
                    (event.currentTarget.contains(selection.anchorNode) || event.currentTarget.contains(selection.focusNode))) {
                  event.preventDefault();
                }
              }}>
              <input
                id={id}
                type={prompt.multiple ? 'checkbox' : 'radio'}
                name={groupName}
                onClick={(event) => event.currentTarget.focus({ preventScroll: true })}
                value={optionIndex}
                aria-keyshortcuts={String(optionIndex + 1)}
                checked={checked}
                disabled={busy}
                onChange={(event) => {
                  const next = selectOption(draft, prompt, optionIndex, event.target.checked);
                  if (mcp && prompt.multiple && next.selected.length > 1) {
                    // The host reserves this label for omission. It cannot
                    // coexist with values, even in a multi-select field.
                    next.selected = option.label === 'Leave out' ? [optionIndex] :
                      next.selected.filter(i => prompt.options[i].label !== 'Leave out');
                  }
                  onChange(next);
                }}
              />
              <span className="question-option-body">
                <span className="question-option-label">{option.label}</span>
                {option.description !== undefined && option.description.length > 0 && (
                  <span className="question-option-desc">{option.description}</span>
                )}
              </span>
              <kbd aria-hidden="true">{optionIndex + 1}</kbd>
            </label>
          );
        })}

        {customEnabled && (
          <>
            <label className="question-option question-other" htmlFor={otherId}>
              <input
                id={otherId}
                type={prompt.multiple ? 'checkbox' : 'radio'}
                name={groupName}
                onClick={(event) => event.currentTarget.focus({ preventScroll: true })}
                value="other"
                aria-keyshortcuts={String(prompt.options.length + 1)}
                checked={draft.other}
                disabled={busy}
                onChange={(event) => onChange(toggleOther(draft, prompt, event.target.checked))}
              />
              <span className="question-option-body">
                <span className="question-option-label">{mcp ? 'Enter a value' : 'Other…'}</span>
              </span>
            </label>
            <textarea
              id={customInputId}
              className="question-other-input"
              rows={2}
              aria-label={`Other answer for: ${prompt.question}`}
              placeholder="Type your own answer…"
              value={draft.custom}
              disabled={busy}
              autoComplete="off"
              spellCheck={false}
              onFocus={() => {
                if (!prompt.options.length && !draft.other) onChange(toggleOther(draft, prompt, true));
              }}
              onPaste={(event) => {
                // Match the textarea's standard Windows line ending conversion.
                const text = event.clipboardData.getData('text/plain').replaceAll('\r\n', '\n');
                if (!hasDisallowedControl(text)) return;
                event.preventDefault();
                onInvalidEdit();
              }}
              onChange={(event) => onChange(setCustomText(draft, prompt, event.target.value))}
            />
          </>
        )}
      </div>
    </fieldset>
  );
}

/**
 * Compact persistent banner shown outside the workbench (Home/Search/Settings)
 * whenever a question is pending. The App switches to the workbench when the
 * question arrives; this keeps the pending question visible and one click away
 * if the user navigates elsewhere while the agent is still waiting.
 */
export function QuestionBanner({
  pending,
  busy,
  recovering = false,
  onAnswer,
}: {
  pending: PendingQuestion;
  busy: boolean;
  recovering?: boolean;
  onAnswer: () => void;
}) {
  return (
    <div className="question-banner" role="status" data-question-banner>
      <span className="question-banner-icon" aria-hidden="true">
        <CircleHelp size={16} strokeWidth={1.8} />
      </span>
      <span className="question-banner-copy">
        <strong>{pending.mcp ? 'MCP form' : questionTitle(pending) + ' from the agent'}</strong>
        <span>
          {pending.mcp ? 'Return to the requesting chat to review.' : pending.questions.length === 1
            ? pending.questions[0]?.question ?? ''
            : `${pending.questions.length} questions are waiting for your answer.`}
        </span>
      </span>
      <button
        type="button"
        className="button button-primary question-banner-answer"
        onClick={onAnswer}
        disabled={busy && !recovering}
      >
        {recovering ? 'View status' : 'Answer'}
      </button>
    </div>
  );
}
