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

function customInput(container: HTMLElement, questionText: string): HTMLInputElement {
  const input = Array.from(
    container.querySelectorAll<HTMLInputElement>('input.question-other-input'),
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

function typeInto(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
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
    const firstInputs = Array.from(fieldsets[0]!.querySelectorAll('input'));
    expect(firstInputs.map((input) => input.type)).toEqual([
      'radio',
      'radio',
      'radio', // Other…
      'text', // "Other…" answer input
    ]);
    const secondInputs = Array.from(fieldsets[1]!.querySelectorAll('input'));
    expect(secondInputs.map((input) => input.type)).toEqual([
      'checkbox',
      'checkbox',
      'checkbox',
      'checkbox', // Other…
      'text', // "Other…" answer input
    ]);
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
    expect(harness.container.querySelector('input.question-other-input')).toBeNull();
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
