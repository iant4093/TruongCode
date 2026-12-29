// @vitest-environment jsdom
// T43 DOM tests for the agent question dock: all questions stacked, native
// radio/checkbox controls, "Other…" custom text, required validation with
// inline errors + focus, exact submit payload, busy state, backend errors,
// Skip, custom-only/custom-disabled variants and the non-workbench banner.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { QuestionBanner, QuestionDock, type QuestionDockProps } from '../components/QuestionDock';
import type { PendingQuestion, QuestionPrompt } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function pending(questions?: QuestionPrompt[]): PendingQuestion {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    session_id: '22222222-2222-4222-8222-222222222222',
    call_id: 'call-question',
    created_at: 1_800_000_000_000,
    questions: questions ?? [
      {
        question: 'Which framework should we use?',
        header: 'Framework',
        options: [
          { label: 'React', description: 'Component UI' },
          { label: 'Svelte', description: 'Compiler UI' },
        ],
        multiple: false,
        custom: true,
      },
      {
        question: 'Which features do you want?',
        options: [{ label: 'Auth' }, { label: 'Billing' }, { label: 'Search' }],
        multiple: true,
        custom: true,
      },
    ],
  };
}

interface Harness {
  root: Root;
  container: HTMLDivElement;
  onSubmit: ReturnType<typeof vi.fn>;
  onSkip: ReturnType<typeof vi.fn>;
  onClearError: ReturnType<typeof vi.fn>;
  rerender: (overrides?: Partial<QuestionDockProps>) => void;
  props: QuestionDockProps;
}

const harnesses: Harness[] = [];

function renderDock(overrides: Partial<QuestionDockProps> = {}): Harness {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  const onSubmit = vi.fn();
  const onSkip = vi.fn();
  const onClearError = vi.fn();
  const props: QuestionDockProps = {
    pending: pending(),
    pendingCount: 1,
    busy: false,
    error: null,
    onSubmit,
    onSkip,
    onClearError,
    ...overrides,
  };
  const render = (next?: Partial<QuestionDockProps>) => {
    Object.assign(props, next);
    act(() => {
      root.render(createElement(QuestionDock, { ...props }));
    });
  };
  render();
  const harness: Harness = {
    root,
    container,
    onSubmit,
    onSkip,
    onClearError,
    rerender: render,
    props,
  };
  harnesses.push(harness);
  return harness;
}

beforeEach(() => {
  document.body.innerHTML = '';
});

afterEach(() => {
  for (const harness of harnesses.splice(0)) {
    act(() => harness.root.unmount());
    harness.container.remove();
  }
  document.body.innerHTML = '';
  vi.restoreAllMocks();
});

function optionInput(container: HTMLElement, label: string): HTMLInputElement {
  const labels = Array.from(container.querySelectorAll<HTMLLabelElement>('label.question-option'));
  const match = labels.find(
    (candidate) => candidate.querySelector('.question-option-label')?.textContent?.trim() === label,
  );
  if (!match) throw new Error(`option ${label} not found`);
  const input = match.querySelector<HTMLInputElement>('input');
  if (!input) throw new Error(`option input ${label} not found`);
  return input;
}

function customInput(container: HTMLElement, questionText: string): HTMLTextAreaElement {
  const input = Array.from(
    container.querySelectorAll<HTMLTextAreaElement>('textarea.question-other-input'),
  ).find((candidate) => candidate.getAttribute('aria-label')?.includes(questionText));
  if (!input) throw new Error(`custom input for ${questionText} not found`);
  return input;
}

function questions(container: HTMLElement): HTMLFieldSetElement[] {
  return Array.from(container.querySelectorAll<HTMLFieldSetElement>('fieldset.question-item'));
}

function button(container: HTMLElement, label: string): HTMLButtonElement {
  const match = Array.from(container.querySelectorAll('button')).find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!match) throw new Error(`button ${label} not found`);
  return match;
}

function click(element: HTMLElement) {
  act(() => {
    element.click();
  });
}

function typeInto(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const prototype =
    input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(prototype, 'value')?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

/** T69: dispatch a cancelable bubbling keydown like a real key press. */
function pressKey(
  target: HTMLElement,
  key: string,
  modifiers: KeyboardEventInit = {},
): KeyboardEvent {
  const event = new KeyboardEvent('keydown', {
    key,
    bubbles: true,
    cancelable: true,
    ...modifiers,
  });
  act(() => {
    target.dispatchEvent(event);
  });
  return event;
}

function submit(container: HTMLElement) {
  const form = container.querySelector('form');
  if (!form) throw new Error('question form not found');
  act(() => {
    form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
  });
}

function errors(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll('.question-item .question-error')).map(
    (node) => node.textContent?.trim() ?? '',
  );
}

describe('QuestionDock rendering', () => {
  it('renders every question stacked with radios/checkboxes, hints, header and progress', () => {
    const { container } = renderDock();
    const dock = container.querySelector('[data-question-dock]');
    expect(dock).not.toBeNull();
    expect(dock?.getAttribute('data-question-id')).toBe('11111111-1111-4111-8111-111111111111');
    expect(container.querySelector('.question-dock-title')?.textContent).toBe('Questions');
    expect(container.querySelector('.question-dock-sub')?.textContent).toContain(
      'waiting for your answer',
    );

    const fieldsets = questions(container);
    expect(fieldsets).toHaveLength(2);
    expect(fieldsets[0]?.querySelector('.question-header')?.textContent).toBe('Framework');
    expect(fieldsets[0]?.querySelector('.question-text')?.textContent).toBe(
      'Which framework should we use?',
    );
    expect(fieldsets[1]?.querySelector('.question-text')?.textContent).toBe(
      'Which features do you want?',
    );
    expect(
      Array.from(container.querySelectorAll('[data-question-progress]')).map(
        (node) => node.textContent,
      ),
    ).toEqual(['1 of 2 questions', '2 of 2 questions']);

    // Single-select → radios; multi-select → checkboxes + "Select all that apply".
    // T69: the "Other…" answer is a textarea (not a single-line input) so the
    // ModEnter mode can insert newlines; it is queried separately below.
    const firstInputs = Array.from(fieldsets[0]!.querySelectorAll('input'));
    expect(firstInputs.map((input) => input.type)).toEqual(['radio', 'radio', 'radio']); // + Other…
    const secondInputs = Array.from(fieldsets[1]!.querySelectorAll('input'));
    expect(secondInputs.map((input) => input.type)).toEqual([
      'checkbox',
      'checkbox',
      'checkbox',
      'checkbox', // + Other…
    ]);
    expect(fieldsets[0]!.querySelectorAll('textarea.question-other-input')).toHaveLength(1);
    expect(fieldsets[1]!.querySelectorAll('textarea.question-other-input')).toHaveLength(1);
    expect(fieldsets[0]?.textContent).not.toContain('Select all that apply');
    expect(fieldsets[1]?.textContent).toContain('Select all that apply');

    // Option descriptions are rendered and every option is labelled by its row.
    expect(fieldsets[0]?.querySelector('.question-option-desc')?.textContent).toBe('Component UI');
    expect(optionInput(container, 'React').checked).toBe(false);
    expect(optionInput(container, 'Other…').checked).toBe(false);
    expect(customInput(container, 'Which framework')).toBeTruthy();
    expect(customInput(container, 'Which features')).toBeTruthy();
    expect(container.querySelector('.question-actions-hint')?.textContent).toContain(
      'turn is not cancelled',
    );
    expect(container.querySelector('[data-question-dock]')?.getAttribute('aria-busy')).toBeNull();
  });

  it('focuses the first option when it appears and restores focus on unmount', () => {
    const trigger = document.createElement('button');
    trigger.textContent = 'trigger';
    document.body.appendChild(trigger);
    trigger.focus();
    const { container, root } = renderDock();
    expect(document.activeElement).toBe(optionInput(container, 'React'));
    act(() => root.unmount());
    expect(document.activeElement).toBe(trigger);
    trigger.remove();
  });

  it('shows a single question with the "Question" heading and no progress line', () => {
    const { container } = renderDock({
      pending: pending([
        {
          question: 'Proceed?',
          options: [{ label: 'Yes' }, { label: 'No' }],
          multiple: false,
          custom: true,
        },
      ]),
    });
    expect(container.querySelector('.question-dock-title')?.textContent).toBe('Question');
    expect(container.querySelectorAll('[data-question-progress]')).toHaveLength(0);
    expect(container.querySelector('.question-dock-queue')).toBeNull();
  });

  it('shows the pending-queue count when several requests are queued', () => {
    const { container } = renderDock({ pendingCount: 3 });
    expect(container.querySelector('.question-dock-queue')?.textContent).toBe('3 pending');
  });
});

describe('QuestionDock validation', () => {
  it('blocks whole concealed pastes, retains the selection and waits for a correction', () => {
    const onDraft = vi.fn();
    const harness = renderDock({
      pending: pending([{ question: 'Name?', options: [], multiple: false, custom: true }]),
      onDraft,
    });
    const input = customInput(harness.container, 'Name?');
    typeInto(input, 'keep this');
    input.setSelectionRange(2, 6);
    onDraft.mockClear();
    function paste(text: string) {
      const event = new Event('paste', { bubbles: true, cancelable: true });
      Object.defineProperty(event, 'clipboardData', {
        value: { getData: (format: string) => format === 'text/plain' ? text : '' },
      });
      act(() => { input.dispatchEvent(event); });
      return event.defaultPrevented;
    }
    expect(paste('prefix\u202esuffix')).toBe(true);
    expect(onDraft).not.toHaveBeenCalled();
    expect(input.value).toBe('keep this');
    expect([input.selectionStart, input.selectionEnd]).toEqual([2, 6]);
    expect(errors(harness.container)[0]).toContain('Invisible or control');
    submit(harness.container);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    typeInto(input, 'unwanted\u200banswer');
    expect(input.value).toBe('keep this');
    expect(onDraft).not.toHaveBeenCalled();
    expect(errors(harness.container)[0]).toContain('Invisible or control');
    expect(paste('Title\r\nمی\u200cتوان 👩\u200d💻')).toBe(false);
    const corrected = 'Title\nمی\u200cتوان 👩\u200d💻';
    typeInto(input, corrected);
    expect(errors(harness.container)).toEqual([]);
    submit(harness.container);
    expect(harness.onSubmit).toHaveBeenCalledWith([{ selected: [], custom: corrected }]);
  });

  it('shows inline required errors for every unanswered question and focuses the first', () => {
    const harness = renderDock();
    submit(harness.container);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    expect(errors(harness.container)).toEqual([
      'Select an option or type your own answer.',
      'Select at least one option or type your own answer.',
    ]);
    const alerts = Array.from(harness.container.querySelectorAll('[role="alert"]'));
    expect(alerts).toHaveLength(2);
    expect(alerts[0]?.id).toBe('question-0-error');
    expect(questions(harness.container)[0]?.getAttribute('aria-describedby')).toBe(
      'question-0-error',
    );
    expect(document.activeElement).toBe(optionInput(harness.container, 'React'));
  });

  it('clears a field error when that answer is edited and validates the next question', () => {
    const harness = renderDock();
    submit(harness.container);
    expect(errors(harness.container)).toHaveLength(2);
    click(optionInput(harness.container, 'Svelte'));
    expect(errors(harness.container)).toEqual(['Select at least one option or type your own answer.']);
    expect(harness.onClearError).toHaveBeenCalled();
    submit(harness.container);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    // Focus moved to the first control of the still-invalid second question.
    expect(document.activeElement).toBe(optionInput(harness.container, 'Auth'));
  });

  it('rejects custom answers longer than the backend cap with an inline error', () => {
    const harness = renderDock({
      pending: pending([
        { question: 'Name?', options: [], multiple: false, custom: true },
      ]),
    });
    typeInto(customInput(harness.container, 'Name?'), 'x'.repeat(501));
    submit(harness.container);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    expect(errors(harness.container)).toEqual(['Your answer must be at most 500 characters.']);
  });
});

describe('QuestionDock submit payloads', () => {
  it('submits the selected single option plus multi options + trimmed custom text', () => {
    const harness = renderDock();
    click(optionInput(harness.container, 'Svelte'));
    click(optionInput(harness.container, 'Auth'));
    click(optionInput(harness.container, 'Search'));
    typeInto(customInput(harness.container, 'Which features'), '  SSO  ');
    submit(harness.container);
    expect(harness.onSubmit).toHaveBeenCalledTimes(1);
    expect(harness.onSubmit).toHaveBeenCalledWith([
      { selected: [1], custom: null },
      { selected: [0, 2], custom: 'SSO' },
    ]);
    expect(errors(harness.container)).toHaveLength(0);
  });

  it('uses "Other…" custom text for a single-select question and unselects the option', () => {
    const harness = renderDock();
    click(optionInput(harness.container, 'React'));
    expect(optionInput(harness.container, 'React').checked).toBe(true);
    const custom = customInput(harness.container, 'Which framework');
    act(() => custom.focus());
    typeInto(custom, 'Vue');
    expect(optionInput(harness.container, 'React').checked).toBe(false);
    expect(optionInput(harness.container, 'Other…').checked).toBe(true);
    click(optionInput(harness.container, 'Billing'));
    submit(harness.container);
    expect(harness.onSubmit).toHaveBeenCalledWith([
      { selected: [], custom: 'Vue' },
      { selected: [1], custom: null },
    ]);
  });

  it('requires custom text when "Other…" is chosen and submits a custom-only question', () => {
    const harness = renderDock({
      pending: pending([{ question: 'What is your name?', options: [], multiple: false, custom: true }]),
    });
    // A custom-only question focuses its text input.
    const input = customInput(harness.container, 'What is your name?');
    expect(document.activeElement).toBe(input);
    submit(harness.container);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    // Focusing the custom input activates "Other…", so the error asks for text.
    expect(errors(harness.container)).toEqual(['Type your own answer, or choose an option.']);
    typeInto(input, 'Ada');
    submit(harness.container);
    expect(harness.onSubmit).toHaveBeenCalledWith([{ selected: [], custom: 'Ada' }]);
  });

  it('hides Other… and sends only options when custom is disabled', () => {
    const harness = renderDock({
      pending: pending([
        { question: 'Pick one', options: [{ label: 'A' }, { label: 'B' }], multiple: false, custom: false },
      ]),
    });
    expect(harness.container.querySelector('.question-other')).toBeNull();
    expect(harness.container.querySelector('textarea.question-other-input')).toBeNull();
    const labels = Array.from(harness.container.querySelectorAll('.question-option-label')).map(
      (node) => node.textContent,
    );
    expect(labels).toEqual(['A', 'B']);
    click(optionInput(harness.container, 'B'));
    submit(harness.container);
    expect(harness.onSubmit).toHaveBeenCalledWith([{ selected: [1], custom: null }]);
  });
});

describe('QuestionDock busy, errors and skip', () => {
  it('shows a spinner/Sending… state and disables every control while busy', () => {
    const harness = renderDock({ busy: true });
    const submitButton = button(harness.container, 'Sending…');
    expect(submitButton.disabled).toBe(true);
    expect(submitButton.querySelector('.spin')).not.toBeNull();
    expect(button(harness.container, 'Skip').disabled).toBe(true);
    expect(
      Array.from(harness.container.querySelectorAll<HTMLInputElement>('input')).every(
        (input) => input.disabled,
      ),
    ).toBe(true);
    expect(harness.container.querySelector('[data-question-dock]')?.getAttribute('aria-busy')).toBe(
      'true',
    );
    submit(harness.container);
    click(button(harness.container, 'Skip'));
    expect(harness.onSubmit).not.toHaveBeenCalled();
    expect(harness.onSkip).not.toHaveBeenCalled();
  });

  it('shows a backend error inline and clears it when the user edits an answer', () => {
    const harness = renderDock({ error: 'question is no longer pending' });
    const backendError = harness.container.querySelector('.question-dock-error');
    expect(backendError?.textContent).toBe('question is no longer pending');
    expect(backendError?.getAttribute('role')).toBe('alert');
    click(optionInput(harness.container, 'React'));
    expect(harness.onClearError).toHaveBeenCalledTimes(1);
  });

  it('calls onSkip from the explicit Skip button only', () => {
    const harness = renderDock();
    submit(harness.container);
    expect(harness.onSkip).not.toHaveBeenCalled();
    click(button(harness.container, 'Skip'));
    expect(harness.onSkip).toHaveBeenCalledTimes(1);
    expect(harness.onSubmit).not.toHaveBeenCalled();
  });
});

describe('QuestionBanner', () => {
  it('names the pending question and offers one Answer action', () => {
    const onAnswer = vi.fn();
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => {
      root.render(
        createElement(QuestionBanner, { pending: pending(), busy: false, onAnswer }),
      );
    });
    const banner = container.querySelector('[data-question-banner]');
    expect(banner).not.toBeNull();
    expect(banner?.textContent).toContain('Questions from the agent');
    expect(banner?.textContent).toContain('2 questions are waiting for your answer.');
    click(button(container, 'Answer'));
    expect(onAnswer).toHaveBeenCalledTimes(1);
    act(() => root.unmount());
    container.remove();
  });

  it('shows the single question text and disables Answer while a command is in flight', () => {
    const onAnswer = vi.fn();
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);
    act(() => {
      root.render(
        createElement(QuestionBanner, {
          pending: pending([
            { question: 'Proceed?', options: [{ label: 'Yes' }], multiple: false, custom: true },
          ]),
          busy: true,
          onAnswer,
        }),
      );
    });
    expect(container.querySelector('[data-question-banner]')?.textContent).toContain(
      'Question from the agent',
    );
    expect(container.querySelector('[data-question-banner]')?.textContent).toContain('Proceed?');
    const answer = button(container, 'Answer');
    expect(answer.disabled).toBe(true);
    click(answer);
    expect(onAnswer).not.toHaveBeenCalled();
    act(() => root.unmount());
    container.remove();
  });
});

describe('QuestionDock — T69 submit-key preference', () => {
  const single = pending([
    {
      question: 'Which framework?',
      options: [{ label: 'React' }, { label: 'Svelte' }],
      multiple: false,
      custom: true,
    },
  ]);

  it('renders the custom answer as a textarea so a newline can be typed', () => {
    const harness = renderDock({ pending: single });
    const custom = customInput(harness.container, 'Which framework');
    expect(custom.tagName).toBe('TEXTAREA');
    expect(custom.getAttribute('rows')).toBe('2');
    expect(custom.getAttribute('aria-label')).toContain('Which framework?');
  });

  it('defaults to Enter mode: Enter in the custom textarea submits, Shift+Enter is left for a newline', () => {
    const harness = renderDock({ pending: single });
    expect(harness.container.querySelector('[data-question-keys-hint]')?.textContent).toBe(
      'Enter submits. Shift+Enter adds a newline.',
    );
    const textarea = customInput(harness.container, 'Which framework?');
    act(() => textarea.focus());
    typeInto(textarea, 'Vue');
    const shift = pressKey(textarea, 'Enter', { shiftKey: true });
    expect(shift.defaultPrevented).toBe(false);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    const enter = pressKey(textarea, 'Enter');
    expect(enter.defaultPrevented).toBe(true);
    expect(harness.onSubmit).toHaveBeenCalledTimes(1);
    expect(harness.onSubmit).toHaveBeenCalledWith([{ selected: [], custom: 'Vue' }]);
  });

  it('Enter mode: Enter on a focused choice submits; Shift+Enter only selects it', () => {
    const harness = renderDock({ pending: single });
    const svelte = optionInput(harness.container, 'Svelte');
    act(() => svelte.focus());
    // OpenCode's "other Enter" (Shift+Enter in Enter mode) selects the choice.
    const shift = pressKey(svelte, 'Enter', { shiftKey: true });
    expect(shift.defaultPrevented).toBe(true);
    expect(svelte.checked).toBe(true);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    // Plain Enter submits the form; ⌘Enter does the same in Enter mode.
    const enter = pressKey(svelte, 'Enter');
    expect(enter.defaultPrevented).toBe(true);
    expect(harness.onSubmit).toHaveBeenCalledWith([{ selected: [1], custom: null }]);
  });

  it('ModEnter mode: plain Enter selects a focused option without submitting; ⌘Enter submits', () => {
    const harness = renderDock({ pending: single, submitKey: 'modEnter', isMac: true });
    expect(harness.container.querySelector('[data-question-keys-hint]')?.textContent).toContain(
      '⌘Enter submits',
    );
    const react = optionInput(harness.container, 'React');
    const svelte = optionInput(harness.container, 'Svelte');
    act(() => react.focus());
    const plain = pressKey(react, 'Enter');
    expect(plain.defaultPrevented).toBe(true);
    expect(react.checked).toBe(true);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    act(() => svelte.focus());
    pressKey(svelte, 'Enter');
    expect(svelte.checked).toBe(true);
    expect(react.checked).toBe(false);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    const mod = pressKey(svelte, 'Enter', { metaKey: true });
    expect(mod.defaultPrevented).toBe(true);
    expect(harness.onSubmit).toHaveBeenCalledTimes(1);
    expect(harness.onSubmit).toHaveBeenCalledWith([{ selected: [1], custom: null }]);
  });

  it('ModEnter mode: Enter in the custom textarea is a newline (no submit); Ctrl+Enter submits multi-line text', () => {
    const harness = renderDock({ pending: single, submitKey: 'modEnter', isMac: false });
    expect(harness.container.querySelector('[data-question-keys-hint]')?.textContent).toContain(
      'Ctrl+Enter submits',
    );
    const textarea = customInput(harness.container, 'Which framework?');
    act(() => textarea.focus());
    typeInto(textarea, 'line one\nline two');
    const plain = pressKey(textarea, 'Enter');
    expect(plain.defaultPrevented).toBe(false);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    const mod = pressKey(textarea, 'Enter', { ctrlKey: true });
    expect(mod.defaultPrevented).toBe(true);
    expect(harness.onSubmit).toHaveBeenCalledTimes(1);
    expect(harness.onSubmit).toHaveBeenCalledWith([
      { selected: [], custom: 'line one\nline two' },
    ]);
  });

  it('ModEnter mode: Skip/Submit buttons keep working; Mod+Enter submits even from a focused button', () => {
    const harness = renderDock({ pending: single, submitKey: 'modEnter', isMac: true });
    click(optionInput(harness.container, 'React'));
    const skip = button(harness.container, 'Skip');
    act(() => skip.focus());
    // Plain Enter on Skip stays native button activation (the browser clicks Skip).
    const plain = pressKey(skip, 'Enter');
    expect(plain.defaultPrevented).toBe(false);
    expect(harness.onSubmit).not.toHaveBeenCalled();
    expect(harness.onSkip).not.toHaveBeenCalled();
    // ⌘Enter always submits/advances, whatever control has focus.
    pressKey(skip, 'Enter', { metaKey: true });
    expect(harness.onSubmit).toHaveBeenCalledWith([{ selected: [0], custom: null }]);
    expect(harness.onSkip).not.toHaveBeenCalled();
    // Buttons still submit/skip through their native click paths.
    submit(harness.container);
    expect(harness.onSubmit).toHaveBeenCalledTimes(2);
    click(skip);
    expect(harness.onSkip).toHaveBeenCalledTimes(1);
  });

  it('ignores Mod+Enter while a submit/skip is already in flight and refuses to double-submit on key repeat', () => {
    const harness = renderDock({ pending: single, submitKey: 'modEnter', busy: true });
    const form = harness.container.querySelector('form');
    if (!form) throw new Error('form not found');
    pressKey(form, 'Enter', { metaKey: true });
    expect(harness.onSubmit).not.toHaveBeenCalled();

    const active = renderDock({ pending: single, submitKey: 'modEnter' });
    click(optionInput(active.container, 'React'));
    const repeat = new KeyboardEvent('keydown', {
      key: 'Enter',
      metaKey: true,
      repeat: true,
      bubbles: true,
      cancelable: true,
    });
    act(() => {
      optionInput(active.container, 'React').dispatchEvent(repeat);
    });
    expect(repeat.defaultPrevented).toBe(true);
    expect(active.onSubmit).not.toHaveBeenCalled();
  });

  it('leaves Alt+Enter untouched (never steals a shell/terminal chord)', () => {
    const harness = renderDock({ pending: single, submitKey: 'modEnter' });
    const textarea = customInput(harness.container, 'Which framework?');
    act(() => textarea.focus());
    const alt = pressKey(textarea, 'Enter', { altKey: true });
    expect(alt.defaultPrevented).toBe(false);
    expect(harness.onSubmit).not.toHaveBeenCalled();
  });
});

describe('Listed choices in the current local question', () => {
  const group = () => pending([pending().questions[1]]);
  const action = (container: HTMLElement) => container.querySelector<HTMLButtonElement>('.question-toggle-choices');
  const selected = (container: HTMLElement) => Array.from(container.querySelectorAll<HTMLInputElement>(
    '.question-panes > :not([hidden]) .question-option:not(.question-other) input:checked',
  ), input => input.value);

  function layout() {
    const view = { height: 220 };
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.matches('.question-panes')) return new DOMRect(0, 0, 320, view.height);
      const y = this.matches('label') ? 70 + Number(this.querySelector('input')?.value) * 45 : 20;
      return new DOMRect(10, y, 285, 33);
    });
    return view;
  }

  it('edits by mouse and keyboard, preserves the custom text and still requires review and submission', () => {
    layout();
    const { container, onSubmit, onSkip } = renderDock();
    expect(action(container)).toBeNull();
    click(optionInput(container, 'Svelte'));
    click(button(container, 'Next'));
    const last = optionInput(container, 'Search');
    const custom = customInput(container, 'Which features');
    const toggle = action(container)!;
    expect(toggle.getAttribute('aria-keyshortcuts')).toBe('A');
    expect(toggle.textContent).toContain('Select all');
    typeInto(custom, '  保存 🎨  ');
    click(last);
    expect(pressKey(last, 'a').defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(last);
    expect(selected(container)).toEqual(['0', '1', '2']);
    expect(container.querySelector('.question-hint [role="status"]')?.textContent).toBe('3 of 3 listed choices selected');
    expect(toggle.textContent).toContain('Clear choices');
    click(toggle);
    expect(selected(container)).toEqual([]);
    expect(optionInput(container, 'Svelte').checked).toBe(true);
    expect(custom.value).toBe('  保存 🎨  ');
    expect(container.querySelector('.question-hint [role="status"]')?.textContent).toBe('0 of 3 listed choices selected');
    expect(Array.from(container.querySelectorAll<HTMLInputElement>('.question-other input'), input => input.checked))
      .toEqual([false, true]);
    click(toggle);
    click(button(container, 'Review'));
    expect(action(container)).toBeNull();
    click(toggle);
    expect(Array.from(container.querySelectorAll('.question-review-value'), item => item.textContent))
      .toEqual(['Svelte', 'Auth', 'Billing', 'Search', '保存 🎨']);
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSkip).not.toHaveBeenCalled();
    click(button(container, 'Submit'));
    expect(onSubmit).toHaveBeenCalledOnce();
    expect(onSubmit).toHaveBeenCalledWith([
      { selected: [1], custom: null }, { selected: [0, 1, 2], custom: '保存 🎨' },
    ]);
  });

  it('ignores arrival typing, modifiers, repeated or composing keys, other controls and stale focus', () => {
    layout();
    const { container, onSubmit } = renderDock({ pending: group() });
    const first = optionInput(container, 'Auth');
    pressKey(first, 'a');
    expect(selected(container)).toEqual([]);
    click(first);
    for (const modifier of [{ metaKey: true }, { ctrlKey: true }, { altKey: true }, { shiftKey: true }]) {
      pressKey(first, 'a', modifier);
    }
    for (const flags of [{ repeat: true }, { isComposing: true }, { keyCode: 229 }]) {
      act(() => { first.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true, ...flags })); });
    }
    for (const control of [customInput(container, 'Which features'), optionInput(container, 'Other…')]) {
      act(() => control.focus());
      expect(pressKey(control, 'a').defaultPrevented).toBe(false);
      pressKey(first, 'a');
    }
    expect(selected(container)).toEqual(['0']);
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it('checks current geometry at activation, including before scroll events, and retires old controls', () => {
    const view = layout();
    const onDraft = vi.fn();
    const { container, rerender, onSubmit } = renderDock({ pending: group(), onDraft });
    const first = optionInput(container, 'Auth');
    const toggle = action(container)!;
    const scroll = () => act(() => { container.querySelector('.question-panes')!.dispatchEvent(new Event('scroll')); });
    click(first);
    expect(toggle.disabled).toBe(false);
    view.height = 190;
    click(toggle);
    pressKey(first, 'a');
    expect(selected(container)).toEqual(['0']);
    scroll();
    expect(toggle.disabled).toBe(true);
    expect(toggle.hasAttribute('aria-keyshortcuts')).toBe(false);
    view.height = 220;
    scroll();
    expect(toggle.disabled).toBe(false);
    for (const disabled of [{ busy: true }, { obscured: true }, { background: true }]) {
      rerender({ busy: false, obscured: false, background: false, ...disabled });
      expect(action(container)).toBeNull();
      pressKey(first, 'a');
      click(toggle);
    }
    rerender({ pending: { ...group(), id: 'replacement' }, background: false });
    click(toggle);
    expect(selected(container)).toEqual([]);
    expect(onDraft).toHaveBeenCalledOnce();
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it('omits bulk editing for MCP forms, including an optional field with a reserved omission choice', () => {
    layout();
    const form: PendingQuestion = {
      ...pending([
        { ...group().questions[0], custom: false, options: [{ label: 'Leave out' }, { label: 'Share' }] },
        { question: 'Confirm', multiple: false, custom: false, options: [{ label: 'Decline' }, { label: 'Send to docs' }] },
      ]),
      mcp: { server: 'docs', tool: 'read', transport: 'stdio' },
    };
    const { container, onSubmit } = renderDock({ pending: form });
    expect(action(container)).toBeNull();
    const leave = optionInput(container, 'Leave out');
    click(leave);
    pressKey(leave, 'a');
    expect(selected(container)).toEqual(['0']);
    expect(onSubmit).not.toHaveBeenCalled();
  });
});

describe('Question navigation and review', () => {
  const tabs = (container: HTMLElement) => Array.from(container.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
  const visible = (container: HTMLElement) => container.querySelectorAll('[role="tabpanel"]:not([hidden])');
  const active = (container: HTMLElement) => container.querySelector<HTMLButtonElement>('[aria-selected="true"]')!;

  it.each([false, true])('steps back within a focused local form without navigating or sending (mac %s)', isMac => {
    const control = isMac ? { metaKey: true } : { ctrlKey: true };
    const { container, onSubmit, onSkip } = renderDock({ isMac, canGoBack: () => true });
    const back = () => button(container, 'Back');
    expect(back().hasAttribute('aria-keyshortcuts')).toBe(false);
    click(optionInput(container, 'Svelte'));
    click(button(container, 'Next'));
    click(optionInput(container, 'Auth'));
    click(container.querySelector<HTMLButtonElement>('.question-next')!);
    const focused = () => document.activeElement as HTMLElement;
    expect(active(container)).toBe(tabs(container)[2]);
    expect(back().getAttribute('aria-keyshortcuts')).toBe(isMac ? 'Meta+[' : 'Control+[');
    expect(back().title).toContain(isMac ? '⌘[' : 'Ctrl+[');
    expect(pressKey(focused(), '[', { ...control, repeat: true }).defaultPrevented).toBe(true);
    expect(active(container)).toBe(tabs(container)[2]);
    expect(pressKey(focused(), '[', control).defaultPrevented).toBe(true);
    expect(focused()).toBe(optionInput(container, 'Auth'));
    expect(optionInput(container, 'Auth').checked).toBe(true);
    expect(pressKey(focused(), '[', control).defaultPrevented).toBe(true);
    expect(focused()).toBe(optionInput(container, 'Svelte'));
    expect(optionInput(container, 'Svelte').checked).toBe(true);
    expect(pressKey(focused(), '[', control).defaultPrevented).toBe(true);
    expect(active(container)).toBe(tabs(container)[0]);
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSkip).not.toHaveBeenCalled();
  });

  it('leaves other bindings, inactive controls, composing and stale edits alone', () => {
    const { container, rerender, onSubmit, onSkip } = renderDock({ isMac: false, canGoBack: () => true });
    click(tabs(container)[1]);
    const text = customInput(container, 'Which features');
    text.focus();
    typeInto(text, 'In progress');
    const ctrl = { ctrlKey: true };
    for (const modifiers of [{}, { metaKey: true }, { ...ctrl, isComposing: true },
      { ...ctrl, keyCode: 229 }, { ...ctrl, altKey: true }, { ...ctrl, shiftKey: true }]) {
      expect(pressKey(text, '[', modifiers).defaultPrevented).toBe(false);
    }
    expect(pressKey(text, 'Dead', { ...ctrl, code: 'BracketLeft' }).defaultPrevented).toBe(false);
    expect(pressKey(tabs(container)[0], '[', ctrl).defaultPrevented).toBe(false);
    rerender({ canGoBack: () => false });
    expect(pressKey(text, '[', ctrl).defaultPrevented).toBe(true);
    expect(active(container)).toBe(tabs(container)[1]);
    rerender({ canGoBack: undefined });
    expect(pressKey(text, '[', ctrl).defaultPrevented).toBe(false);
    rerender({ canGoBack: () => true, background: true });
    expect(button(container, 'Back').hasAttribute('aria-keyshortcuts')).toBe(false);
    // A background answer stays in place without invoking window history.
    expect(pressKey(document.activeElement as HTMLElement, '[', ctrl).defaultPrevented).toBe(true);
    expect(active(container)).toBe(tabs(container)[1]);
    rerender({ background: false, stopping: true });
    pressKey(document.activeElement as HTMLElement, '[', ctrl);
    expect(active(container)).toBe(tabs(container)[1]);
    rerender({ stopping: false });
    text.focus();
    expect(pressKey(text, '[', ctrl).defaultPrevented).toBe(true);
    expect(active(container)).toBe(tabs(container)[0]);
    click(tabs(container)[1]);
    expect(text.value).toBe('In progress');
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSkip).not.toHaveBeenCalled();
  });

  it('uses one visible question at a time, retains choices and shows the exact combined answers before sending', () => {
    const { container, onSubmit, onSkip } = renderDock();
    expect(visible(container)).toHaveLength(1);
    expect(active(container).getAttribute('aria-controls')).toBe(visible(container)[0].id);
    expect(container.querySelector('.question-count')?.textContent).toBe('0 of 2 answered');
    expect(container.querySelector('.question-submit')).toBeNull();
    click(button(container, 'Next'));
    expect(errors(container)).toEqual(['Select an option or type your own answer.']);
    click(optionInput(container, 'React'));
    click(button(container, 'Next'));
    expect(document.activeElement).toBe(optionInput(container, 'Auth'));
    expect(active(container)).toBe(tabs(container)[1]);
    expect(tabs(container)[0].getAttribute('aria-label')).toContain('Answered');
    click(optionInput(container, 'Auth'));
    click(optionInput(container, 'Search'));
    typeInto(customInput(container, 'Which features'), '  <img src=x>  ');
    click(container.querySelector<HTMLButtonElement>('.question-next')!);
    expect(visible(container)).toHaveLength(1);
    expect(visible(container)[0].getAttribute('aria-labelledby')).toBe(active(container).id);
    expect(active(container)).toBe(tabs(container)[2]);
    expect(document.activeElement).toBe(visible(container)[0]);
    expect(container.querySelector('.question-count')?.textContent).toBe('2 of 2 answered');
    const reviewed = () => Array.from(container.querySelectorAll('.question-review-value'), (item) => item.textContent);
    expect(reviewed()).toEqual(['React', 'Auth', 'Search', '<img src=x>']);
    expect(container.querySelector('img')).toBeNull();
    click(container.querySelector<HTMLButtonElement>('.question-edit')!);
    expect(document.activeElement).toBe(optionInput(container, 'React'));
    click(optionInput(container, 'Svelte'));
    click(tabs(container)[2]);
    expect(reviewed()).toEqual(['Svelte', 'Auth', 'Search', '<img src=x>']);
    expect(onSubmit).not.toHaveBeenCalled();
    click(button(container, 'Submit'));
    expect(onSubmit).toHaveBeenCalledWith([
      { selected: [1], custom: null }, { selected: [0, 2], custom: '<img src=x>' },
    ]);
    expect(onSkip).not.toHaveBeenCalled();
  });

  it('bounds roving focus, jumps to the first invalid answer, and never activates a hidden tab on repeats', () => {
    const { container, onSubmit } = renderDock();
    const strip = tabs(container);
    expect(strip.map((item) => item.tabIndex)).toEqual([0, -1, -1]);
    click(strip[0]);
    pressKey(strip[0], 'ArrowLeft');
    expect(document.activeElement).toBe(strip[0]);
    pressKey(strip[0], 'ArrowRight');
    expect(document.activeElement).toBe(strip[1]);
    expect(strip.map((item) => item.tabIndex)).toEqual([-1, 0, -1]);
    expect(pressKey(strip[1], 'ArrowRight', { altKey: true }).defaultPrevented).toBe(false);
    act(() => { strip[1].dispatchEvent(new KeyboardEvent('keydown', { key: 'End', bubbles: true, repeat: true })); });
    expect(document.activeElement).toBe(strip[1]);
    pressKey(strip[1], 'End');
    pressKey(strip[2], 'ArrowRight');
    expect(document.activeElement).toBe(strip[2]);
    expect(container.querySelectorAll('.question-review-missing')).toHaveLength(2);
    pressKey(strip[2], 'Home');
    expect(document.activeElement).toBe(strip[0]);
    click(optionInput(container, 'Svelte'));
    click(strip[2]);
    click(button(container, 'Submit'));
    expect(document.activeElement).toBe(optionInput(container, 'Auth'));
    expect(active(container)).toBe(strip[1]);
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it('ignores arrival keystrokes, digits in custom text, composition, modifiers and held keys', () => {
    const now = vi.spyOn(performance, 'now').mockReturnValue(100);
    const { container, onSubmit } = renderDock();
    const first = optionInput(container, 'React');
    pressKey(first, '1');
    pressKey(first, 'Enter');
    expect(first.checked).toBe(false);
    expect(errors(container)).toEqual([]);
    now.mockReturnValue(900);
    pressKey(first, '2');
    const second = optionInput(container, 'Svelte');
    expect(second.checked).toBe(true);
    expect(document.activeElement).toBe(second);
    for (const modifiers of [{ altKey: true }, { shiftKey: true }, { metaKey: true }, { ctrlKey: true }]) {
      expect(pressKey(second, '1', modifiers).defaultPrevented).toBe(false);
    }
    for (const detail of [{ isComposing: true }, { keyCode: 229 }, { repeat: true }]) {
      for (const key of ['1', 'Enter']) {
        act(() => { second.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, ...detail })); });
      }
    }
    expect(second.checked).toBe(true);
    expect(active(container)).toBe(tabs(container)[0]);
    pressKey(second, 'Enter');
    const search = optionInput(container, 'Search');
    pressKey(optionInput(container, 'Auth'), '3');
    expect(search.checked).toBe(true);
    pressKey(search, 'ArrowUp');
    expect(document.activeElement).toBe(optionInput(container, 'Billing'));
    expect(optionInput(container, 'Billing').checked).toBe(false);
    const text = customInput(container, 'Which features');
    act(() => text.focus());
    typeInto(text, '21');
    for (const key of ['1', '2', 'ArrowRight', 'Home', 'End']) {
      expect(pressKey(text, key).defaultPrevented).toBe(false);
    }
    expect(optionInput(container, 'Auth').checked).toBe(false);
    expect(text.value).toBe('21');
    pressKey(text, 'Enter');
    expect(onSubmit).not.toHaveBeenCalled();
    expect(active(container)).toBe(tabs(container)[2]);
    pressKey(visible(container)[0] as HTMLElement, 'Enter');
    expect(onSubmit).toHaveBeenCalledTimes(1);
  });

  it('keeps the Mod+Enter preference through selection, review and explicit send', () => {
    const { container, onSubmit } = renderDock({ submitKey: 'modEnter' });
    const first = optionInput(container, 'React');
    pressKey(first, 'Enter');
    expect(first.checked).toBe(true);
    pressKey(first, 'Enter', { metaKey: true });
    expect(active(container)).toBe(tabs(container)[1]);
    const text = customInput(container, 'Which features');
    typeInto(text, 'Line one\nLine two');
    expect(pressKey(text, 'Enter').defaultPrevented).toBe(false);
    pressKey(text, 'Enter', { ctrlKey: true });
    expect(active(container)).toBe(tabs(container)[2]);
    expect(onSubmit).not.toHaveBeenCalled();
    pressKey(visible(container)[0] as HTMLElement, 'Enter', { ctrlKey: true });
    expect(onSubmit).toHaveBeenCalledWith([{ selected: [0], custom: null }, { selected: [], custom: 'Line one\nLine two' }]);
  });

  it('minimizes and reopens without skipping or overwriting a selected option when tabbing past custom text', () => {
    const { container, onSubmit, onSkip } = renderDock();
    click(optionInput(container, 'Svelte'));
    act(() => customInput(container, 'Which framework').focus());
    expect(optionInput(container, 'Svelte').checked).toBe(true);
    const toggle = container.querySelector<HTMLButtonElement>('.question-toggle')!;
    click(toggle);
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(container.querySelector('form')?.hidden).toBe(true);
    click(toggle);
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(optionInput(container, 'Svelte'));
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSkip).not.toHaveBeenCalled();
  });

  it('keeps an active editor or tab list focused but hands focus back to a returning question', () => {
    const editor = document.createElement('textarea');
    editor.value = 'A pending draft';
    const tab = document.createElement('button');
    tab.setAttribute('role', 'tab');
    document.body.append(editor, tab);
    editor.focus();
    const { container, rerender, onSubmit, onSkip } = renderDock({ background: true });
    expect(document.activeElement).toBe(editor);
    rerender({ obscured: true });
    tab.focus();
    rerender({ obscured: false, background: false });
    expect(document.activeElement).toBe(tab);
    rerender({ background: true });
    tab.blur();
    rerender({ background: false });
    expect(document.activeElement).toBe(optionInput(container, 'React'));
    expect(editor.value).toBe('A pending draft');
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSkip).not.toHaveBeenCalled();
  });

  it('does not select an option while its multiline description is selected', () => {
    const single = { ...pending().questions[0],
      options: [{ label: 'React', description: 'First line\nSecond line' }] };
    const { container, onSubmit, onSkip } = renderDock({ pending: pending([single]) });
    const description = container.querySelector<HTMLElement>('.question-option-desc')!;
    const selection = window.getSelection()!;
    selection.selectAllChildren(description);
    expect(String(selection)).toBe('First line\nSecond line');
    act(() => {
      description.dispatchEvent(new MouseEvent('click', { detail: 1, bubbles: true, cancelable: true }));
    });
    expect(optionInput(container, 'React').checked).toBe(false);
    selection.removeAllRanges();
    act(() => description.click());
    expect(optionInput(container, 'React').checked).toBe(true);
    const other = optionInput(container, 'Other…');
    act(() => other.click());
    expect(document.activeElement).toBe(other);
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSkip).not.toHaveBeenCalled();
  });

  it('rejects key events from hidden steps even after reaching review', () => {
    const { container, onSubmit, onSkip } = renderDock();
    const react = optionInput(container, 'React');
    act(() => react.click());
    act(() => container.querySelector<HTMLButtonElement>('.question-next')!.click());
    act(() => optionInput(container, 'Auth').click());
    act(() => container.querySelector<HTMLButtonElement>('.question-next')!.click());
    expect(container.querySelector('.question-review')).not.toBeNull();
    pressKey(react, 'Enter');
    pressKey(react, '2');
    expect(react.checked).toBe(true);
    expect(onSubmit).not.toHaveBeenCalled();
    expect(onSkip).not.toHaveBeenCalled();
  });

  it('keeps one simple question free of tabs, overview and next/previous steps', () => {
    const { container } = renderDock({ pending: pending([pending().questions[0]]) });
    expect(container.querySelector('[role="tablist"], .question-back, .question-next, .question-review')).toBeNull();
    expect(button(container, 'Submit')).toBeTruthy();
  });
});
