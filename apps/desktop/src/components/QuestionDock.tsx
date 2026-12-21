// T43 — the agent question dock.
//
// Rendered above the composer in the workbench while the agent is blocked on
// the desktop `question` tool. It shows every question of the active request
// stacked in one scrollable card: radio options for single-select, checkboxes
// for multi-select, an always-available "Other…" text input when the question
// allows custom answers (OpenCode adds "Type your own answer" automatically),
// inline required/validation errors, Submit and Skip. The host validates the
// same rules again; the dock validates first so a user never sends a round trip
// for an empty answer.
//
// Focus: when a question appears the first option (or the first "Other…" input
// for a custom-only question) is focused. Escape is owned by App's global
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
// native Enter activation (Submit submits, Skip skips) and Mod+Enter always
// submits. The hint next to the actions names the configured key.
import { useEffect, useId, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { CircleHelp, Loader2 } from 'lucide-react';
import type { PendingQuestion, QuestionAnswerInput, QuestionPrompt } from '../contract';
import { replyStatusMessage, type ReplyStatus } from '../lib/pendingReply';
import { questionSubmitKeyNote, type QuestionSubmitKey } from '../lib/preferences';
import {
  buildQuestionAnswers,
  emptyDrafts,
  questionEnterAction,
  questionProgress,
  questionTitle,
  selectOption,
  setCustomText,
  toggleOther,
  validateQuestionDraft,
  type QuestionEnterTarget,
  type QuestionDraft,
} from '../lib/questions';

export interface QuestionDockProps {
  pending: PendingQuestion;
  /** Number of pending requests in the queue (the dock shows the first). */
  pendingCount: number;
  /** A submit/skip command for this question is in flight. */
  busy: boolean;
  progress?: ReplyStatus;
  /** Last backend error for this question (shown inline). */
  error: string | null;
  onSubmit: (answers: QuestionAnswerInput[]) => void;
  onSkip: () => void;
  /** Clear the backend error as soon as the user edits an answer. */
  onClearError?: () => void;
  /** T69: Enter mode (default) or Mod+Enter mode for submitting the form. */
  submitKey?: QuestionSubmitKey;
  /** T69: platform label for hints (`⌘` on macOS, `Ctrl` elsewhere); defaults from the UA. */
  isMac?: boolean;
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

export function QuestionDock({
  pending,
  pendingCount,
  busy,
  progress,
  error,
  onSubmit,
  onSkip,
  onClearError,
  submitKey = 'enter',
  isMac = detectMacPlatform(),
}: QuestionDockProps) {
  const [drafts, setDrafts] = useState<QuestionDraft[]>(() => emptyDrafts(pending));
  const [fieldErrors, setFieldErrors] = useState<Record<number, string>>({});
  const rootRef = useRef<HTMLElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const baseId = useId();
  const total = pending.questions.length;
  const recovering = progress && progress.phase !== 'sending';

  // Focus the first answer control when the dock appears; restore the prior
  // focus (usually the composer) when it goes away.
  useEffect(() => {
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const root = rootRef.current;
    const firstOption = root?.querySelector<HTMLElement>(
      'input[type="radio"], input[type="checkbox"]',
    );
    const firstText = root?.querySelector<HTMLElement>('input[type="text"], textarea');
    // A custom-only question (no options) focuses its "Other…" text input;
    // every other question focuses its first option control.
    const first =
      pending.questions[0]?.options.length === 0
        ? firstText ?? firstOption
        : firstOption ?? firstText;
    first?.focus();
    return () => {
      const previous = previousFocusRef.current;
      if (previous && previous.isConnected) {
        previous.focus();
      }
    };
  }, []);

  function updateDraft(index: number, next: QuestionDraft) {
    setDrafts((current) => current.map((draft, position) => (position === index ? next : draft)));
    setFieldErrors((current) => {
      if (!(index in current)) return current;
      const copy = { ...current };
      delete copy[index];
      return copy;
    });
    onClearError?.();
  }

  function focusQuestion(index: number) {
    const root = rootRef.current;
    if (!root) return;
    const question = pending.questions[index];
    const optionTarget = root.querySelector<HTMLElement>(
      `[data-question-index="${index}"] input[type="radio"], [data-question-index="${index}"] input[type="checkbox"]`,
    );
    const textTarget = root.querySelector<HTMLElement>(
      `[data-question-index="${index}"] input[type="text"], [data-question-index="${index}"] textarea`,
    );
    const target =
      question !== undefined && question.options.length === 0
        ? textTarget ?? optionTarget
        : optionTarget ?? textTarget;
    target?.focus();
  }

  function submitDock() {
    if (busy) return;
    // Validate every question so all missing answers are visible at once;
    // focus the first invalid one.
    const errors: Record<number, string> = {};
    let firstInvalid: number | null = null;
    pending.questions.forEach((prompt, index) => {
      const error = validateQuestionDraft(
        prompt,
        drafts[index] ?? { selected: [], other: false, custom: '' },
      );
      if (error !== null) {
        errors[index] = error;
        if (firstInvalid === null) firstInvalid = index;
      }
    });
    if (firstInvalid !== null) {
      setFieldErrors(errors);
      focusQuestion(firstInvalid);
      return;
    }
    const result = buildQuestionAnswers(pending, drafts);
    if (!result.ok) {
      setFieldErrors({ [result.index]: result.error });
      focusQuestion(result.index);
      return;
    }
    setFieldErrors({});
    onSubmit(result.answers);
  }

  function handleSubmit(event: React.FormEvent<HTMLFormElement>) {
    event.preventDefault();
    submitDock();
  }

  /**
   * T69: Enter handling for the whole form. `questionEnterAction` holds the
   * mode rules; this only maps the DOM target and performs the action.
   */
  function handleFormKeyDown(event: ReactKeyboardEvent<HTMLFormElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    if (target === null) return;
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
      if (!event.repeat) submitDock();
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

  function handleSkip() {
    if (busy) return;
    onSkip();
  }

  return (
    <section
      ref={rootRef}
      className={`question-dock${busy ? ' is-busy' : ''}`}
      data-question-dock
      data-question-id={pending.id}
      aria-label={`${questionTitle(pending)} from the agent`}
      aria-busy={(busy && !recovering) || undefined}
    >
      <header className="question-dock-head">
        <div className="question-dock-heading">
          <span className="question-dock-icon" aria-hidden="true">
            <CircleHelp size={16} strokeWidth={1.8} />
          </span>
          <h2 className="question-dock-title">{questionTitle(pending)}</h2>
          {pendingCount > 1 && (
            <span className="question-dock-queue" title="More questions are waiting after this one">
              {pendingCount} pending
            </span>
          )}
        </div>
        <p className="question-dock-sub">
          The agent is waiting for your answer before it continues.
        </p>
      </header>

      <form
        className="question-dock-form"
        onSubmit={handleSubmit}
        onKeyDown={handleFormKeyDown}
        noValidate
      >
        {pending.questions.map((prompt, index) => (
          <QuestionField
            key={`${pending.id}:${index}`}
            prompt={prompt}
            index={index}
            total={total}
            baseId={baseId}
            draft={drafts[index] ?? { selected: [], other: false, custom: '' }}
            error={fieldErrors[index] ?? null}
            busy={busy}
            onChange={(next) => updateDraft(index, next)}
          />
        ))}

        {error !== null && error.length > 0 && (
          <p className="question-error question-dock-error" role="alert">
            {error}
          </p>
        )}

        <div className="question-actions">
          <button type="submit" className="button button-primary question-submit" disabled={busy}
            onClick={(event) => { if (event.detail > 1) event.preventDefault(); }}>
            {busy ? (
              <>
                <Loader2 size={14} className="spin" aria-hidden="true" />
                Sending…
              </>
            ) : (
              'Submit'
            )}
          </button>
          <button
            type="button"
            className="button button-quiet question-skip"
            onClick={(event) => { if (event.detail < 2) handleSkip(); }}
            disabled={busy}
          >
            Skip
          </button>
          {recovering ? (
            <>
              <button type="button" className="button button-quiet"
                disabled={progress.phase === 'checking'} onClick={progress.check}>
                Check status
              </button>
              <span className="question-actions-hint" role="status">{replyStatusMessage(progress.phase)}</span>
            </>
          ) : (
            <>
              <span className="question-keys-hint" data-question-keys-hint>
                {questionSubmitKeyNote(submitKey, isMac)}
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

function QuestionField({
  prompt,
  index,
  total,
  baseId,
  draft,
  error,
  busy,
  onChange,
}: {
  prompt: QuestionPrompt;
  index: number;
  total: number;
  baseId: string;
  draft: QuestionDraft;
  error: string | null;
  busy: boolean;
  onChange: (next: QuestionDraft) => void;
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
      {prompt.multiple && <p className="question-hint">Select all that apply</p>}

      <div className="question-options">
        {prompt.options.map((option, optionIndex) => {
          const id = `${groupName}-option-${optionIndex}`;
          const checked = draft.selected.includes(optionIndex);
          return (
            <label key={optionIndex} className="question-option" htmlFor={id}>
              <input
                id={id}
                type={prompt.multiple ? 'checkbox' : 'radio'}
                name={groupName}
                value={optionIndex}
                checked={checked}
                disabled={busy}
                onChange={(event) =>
                  onChange(selectOption(draft, prompt, optionIndex, event.target.checked))
                }
              />
              <span className="question-option-body">
                <span className="question-option-label">{option.label}</span>
                {option.description !== undefined && option.description.length > 0 && (
                  <span className="question-option-desc">{option.description}</span>
                )}
              </span>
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
                value="other"
                checked={draft.other}
                disabled={busy}
                onChange={(event) => onChange(toggleOther(draft, prompt, event.target.checked))}
              />
              <span className="question-option-body">
                <span className="question-option-label">Other…</span>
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
                if (!draft.other) onChange(toggleOther(draft, prompt, true));
              }}
              onChange={(event) => onChange(setCustomText(draft, prompt, event.target.value))}
            />
          </>
        )}
      </div>

      {error !== null && (
        <p id={errorId} className="question-error" role="alert">
          {error}
        </p>
      )}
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
  onAnswer,
}: {
  pending: PendingQuestion;
  busy: boolean;
  onAnswer: () => void;
}) {
  return (
    <div className="question-banner" role="status" data-question-banner>
      <span className="question-banner-icon" aria-hidden="true">
        <CircleHelp size={16} strokeWidth={1.8} />
      </span>
      <span className="question-banner-copy">
        <strong>{questionTitle(pending)} from the agent</strong>
        <span>
          {pending.questions.length === 1
            ? pending.questions[0]?.question ?? ''
            : `${pending.questions.length} questions are waiting for your answer.`}
        </span>
      </span>
      <button
        type="button"
        className="button button-primary question-banner-answer"
        onClick={onAnswer}
        disabled={busy}
      >
        Answer
      </button>
    </div>
  );
}
