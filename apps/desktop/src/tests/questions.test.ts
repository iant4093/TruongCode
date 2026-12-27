// T43 — pure helpers for the structured-question flow: payload shape guards,
// pending-queue reducer, draft editing, validation mirroring the Rust backend,
// payload building and progress/title copy.
import { describe, expect, it } from 'vitest';
import type { PendingQuestion, QuestionPrompt } from '../contract';
import {
  QUESTION_CUSTOM_MAX_CHARS,
  applyQuestionResolved,
  buildQuestionAnswers,
  draftsComplete,
  emptyDrafts,
  hasPendingQuestion,
  initialQuestionsState,
  isNewQuestionArrival,
  isPendingQuestionPayload,
  isQuestionResolvedPayload,
  questionEnterAction,
  questionProgress,
  questionTitle,
  reconcileQuestions,
  selectOption,
  setCustomText,
  toggleListedChoices,
  toggleOther,
  upsertPendingQuestion,
  validateQuestionDraft,
  type QuestionDraft,
  type QuestionEnterInput,
  type QuestionsState,
} from '../lib/questions';

function multiQuestion(): PendingQuestion {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    session_id: '22222222-2222-4222-8222-222222222222',
    call_id: 'call-1',
    created_at: 1_800_000_000_000,
    questions: [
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

function single(overrides: Partial<QuestionPrompt> = {}): QuestionPrompt {
  return {
    question: 'Proceed?',
    options: [{ label: 'Yes' }, { label: 'No' }],
    multiple: false,
    custom: true,
    ...overrides,
  };
}

const draft = (overrides: Partial<QuestionDraft> = {}): QuestionDraft => ({
  selected: [],
  other: false,
  custom: '',
  ...overrides,
});

describe('bulk choices in a local question', () => {
  it('selects in listed order, then clears just those answers without modifying Other', () => {
    const pending = multiQuestion();
    const partial = draft({ selected: [2, 0], other: true, custom: ' 追加 🐧 ' });
    const all = toggleListedChoices(pending, 1, partial)!;
    expect(all).toEqual({ ...partial, selected: [0, 1, 2] });
    expect(partial.selected).toEqual([2, 0]);
    expect(toggleListedChoices(pending, 1, all)).toEqual({ ...partial, selected: [] });
    expect(buildQuestionAnswers(pending, [draft({ selected: [1] }), all])).toEqual({
      ok: true, answers: [{ selected: [1], custom: null }, { selected: [0, 1, 2], custom: '追加 🐧' }],
    });
  });

  it('rejects single-select, malformed, unlisted and server-owned choices', () => {
    const pending = multiQuestion();
    for (const index of [0, 2, -1]) expect(toggleListedChoices(pending, index, draft())).toBeUndefined();
    for (const selected of [[0, 0], [-1], [3], [0.5]]) {
      expect(toggleListedChoices(pending, 1, draft({ selected }))).toBeUndefined();
    }
    for (const labels of [[], ['one'], ['one', ' '], ['A', ' A'], ['first', 'bad\u200b']]) {
      const prompt = single({ multiple: true, options: labels.map(label => ({ label })) });
      expect(toggleListedChoices({ ...pending, questions: [prompt] }, 0, draft())).toBeUndefined();
    }
    expect(toggleListedChoices({ ...pending, mcp: undefined }, 1, draft())).toBeUndefined();
    expect(toggleListedChoices({ ...pending, mcp: { server: 'docs', tool: 'fields', transport: 'stdio' } }, 1,
      draft())).toBeUndefined();
  });
});

describe('question payload guards', () => {
  it('rejects concealed controls in every displayed field and untrimmed answers', () => {
    const pending = multiQuestion();
    for (const code of [0x07, 0xad, 0x34f, 0x61c, 0x180e, 0x200b, 0x200e, 0x200f, 0x2028, 0x2029,
      0x202a, 0x202e, 0x2060, 0x2066, 0x206f, 0xd800, 0xfeff, 0xfff9, 0xfffb, 0xe0001, 0xe0061, 0xe007f]) {
      const concealed = String.fromCodePoint(code);
      for (const prompt of [
        single({ question: 'Question' + concealed }), single({ header: concealed + 'Title' }),
        single({ options: [{ label: 'Opt' + concealed + 'ion' }, { label: 'Option' }] }),
        single({ options: [{ label: 'Option', description: concealed + 'Description' }] }),
      ]) {
        expect(isPendingQuestionPayload({ ...pending, questions: [prompt] })).toBe(false);
      }
      const invalid = draft({ other: true, custom: concealed + 'answer' });
      expect(buildQuestionAnswers({ ...pending, questions: [single()] }, [invalid])).toMatchObject({
        ok: false, index: 0, error: 'Your answer contains characters that are not allowed.',
      });
    }
    for (const field of ['header', 'label', 'description']) {
      const prompt = single({ options: [{ label: 'OK' }] });
      if (field === 'header') prompt.header = 'Bad\ntitle';
      else if (field === 'label') prompt.options[0].label = 'Bad\nlabel';
      else prompt.options[0].description = 'Bad\tdescription';
      expect(isPendingQuestionPayload({ ...pending, questions: [prompt] })).toBe(false);
    }
  });

  it('retains joined scripts, flags and emoji in multiline questions and answers', () => {
    const line = 'עברית می\u200cتوان ک\u200dش क्\u200dष e\u0301 🇻🇳 👩\u200d💻';
    const custom = 'First line\n' + line + '\twords';
    const item = single({ question: custom, options: [{ label: line }] });
    const pending = { ...multiQuestion(), questions: [item] };
    expect(isPendingQuestionPayload(pending)).toBe(true);
    expect(buildQuestionAnswers(pending, [draft({ other: true, custom })])).toEqual({
      ok: true, answers: [{ selected: [], custom }],
    });
  });

  it('accepts the Rust PendingQuestion shape and rejects malformed payloads', () => {
    const pending = multiQuestion();
    expect(isPendingQuestionPayload(pending)).toBe(true);
    expect(isPendingQuestionPayload(null)).toBe(false);
    expect(isPendingQuestionPayload('nope')).toBe(false);
    expect(isPendingQuestionPayload({ ...pending, id: '' })).toBe(false);
    expect(isPendingQuestionPayload({ ...pending, questions: [] })).toBe(false);
    expect(isPendingQuestionPayload({ ...pending, questions: [{ question: 'x', options: [] }] })).toBe(
      true,
    );
    expect(
      isPendingQuestionPayload({ ...pending, questions: [{ question: 'x', options: 'bad' }] }),
    ).toBe(false);
    expect(
      isPendingQuestionPayload({ ...pending, questions: [{ question: 'x', options: [{}] }] }),
    ).toBe(false);
    expect(isPendingQuestionPayload({ ...pending, created_at: 'now' })).toBe(false);
    // A minimal pending question (backend defaults multiple=false/custom=true)
    // is accepted; the dock reads those fields only from validated payloads.
    const minimal = {
      id: 'a',
      session_id: 'b',
      call_id: 'c',
      created_at: 1,
      questions: [{ question: 'Q?', options: [{ label: 'A' }] }],
    };
    expect(isPendingQuestionPayload(minimal)).toBe(true);
  });

  it('accepts only the three resolved statuses', () => {
    for (const status of ['answered', 'skipped', 'cancelled'] as const) {
      expect(isQuestionResolvedPayload({ id: 'abc', status })).toBe(true);
    }
    expect(isQuestionResolvedPayload({ id: 'abc', status: 'pending' })).toBe(false);
    expect(isQuestionResolvedPayload({ id: '', status: 'answered' })).toBe(false);
    expect(isQuestionResolvedPayload(null)).toBe(false);
    expect(isQuestionResolvedPayload({ id: 'abc' })).toBe(false);
  });
});

describe('pending queue reducer', () => {
  it('upserts without duplicating an id and clears the previous error', () => {
    const pending = multiQuestion();
    let state: QuestionsState = initialQuestionsState();
    expect(hasPendingQuestion(state)).toBe(false);
    state = upsertPendingQuestion(state, pending);
    expect(state.pending).toHaveLength(1);
    expect(state.pending[0]?.id).toBe(pending.id);
    const duplicate = upsertPendingQuestion(state, pending);
    expect(duplicate).toBe(state);
    const withError = { ...state, error: 'old error', busyId: pending.id };
    const next = upsertPendingQuestion(withError, { ...pending, id: 'another' });
    expect(next.pending).toHaveLength(2);
    expect(next.error).toBeNull();
    expect(hasPendingQuestion(next)).toBe(true);
  });

  it('removes a resolved question, clears busy/error for it and ignores unknown ids', () => {
    const pending = multiQuestion();
    const state: QuestionsState = { pending: [pending], busyId: pending.id, error: 'nope' };
    const resolved = applyQuestionResolved(state, { id: pending.id });
    expect(resolved.pending).toEqual([]);
    expect(resolved.busyId).toBeNull();
    expect(resolved.error).toBeNull();
    const unknown = applyQuestionResolved(state, { id: 'missing' });
    expect(unknown).toBe(state);
    // Resolving a different id keeps the busy indicator of the active one.
    const second = { ...pending, id: 'second' };
    const two: QuestionsState = { pending: [pending, second], busyId: pending.id, error: 'e' };
    const kept = applyQuestionResolved(two, { id: 'second' });
    expect(kept.pending.map((entry) => entry.id)).toEqual([pending.id]);
    expect(kept.busyId).toBe(pending.id);
    expect(kept.error).toBe('e');
  });

  it('reconciles with the host pending query (reload / stale refresh)', () => {
    const pending = multiQuestion();
    const state: QuestionsState = { pending: [pending], busyId: null, error: null };
    // Same ids + questions → identical state object (no needless re-render).
    expect(reconcileQuestions(state, [multiQuestion()])).toBe(state);
    // Dropped on the host → clears pending/busy/error.
    const busyError: QuestionsState = { ...state, busyId: pending.id, error: 'stale' };
    const cleared = reconcileQuestions(busyError, []);
    expect(cleared.pending).toEqual([]);
    expect(cleared.busyId).toBeNull();
    expect(cleared.error).toBeNull();
    // Still pending with the same id while busy: busy and inline error survive
    // (a stale-answer refresh should keep the dock and its explanation).
    const kept = reconcileQuestions(busyError, [multiQuestion()]);
    expect(kept.busyId).toBe(pending.id);
    expect(kept.error).toBe('stale');
    // New server order / new question replaces the queue; missing local ids
    // are dropped and a new pending keeps drafts untouched (dock keyed by id).
    const fresh = { ...pending, id: 'fresh', questions: [single()] };
    const replaced = reconcileQuestions(busyError, [fresh]);
    expect(replaced.pending.map((entry) => entry.id)).toEqual(['fresh']);
    expect(replaced.busyId).toBeNull();
    expect(replaced.error).toBe('stale');
    // A pending question whose text changed is treated as new data.
    const edited = multiQuestion();
    edited.questions[0] = { ...edited.questions[0]!, question: 'Changed?' };
    const updated = reconcileQuestions(state, [edited]);
    expect(updated).not.toBe(state);
    expect(updated.pending[0]?.questions[0]?.question).toBe('Changed?');
  });
});

describe('draft editing', () => {
  it('single-select replaces the choice and unchecks Other…', () => {
    const prompt = single();
    let current = draft({ selected: [0], other: true, custom: 'own' });
    current = selectOption(current, prompt, 1, true);
    expect(current).toEqual({ selected: [1], other: false, custom: 'own' });
    // Radio semantics: checking the same option keeps it selected.
    current = selectOption(current, prompt, 1, true);
    expect(current.selected).toEqual([1]);
  });

  it('multi-select toggles indices in ascending order', () => {
    const prompt = single({
      multiple: true,
      options: [{ label: 'A' }, { label: 'B' }, { label: 'C' }],
    });
    let current = draft();
    current = selectOption(current, prompt, 2, true);
    current = selectOption(current, prompt, 0, true);
    expect(current.selected).toEqual([0, 2]);
    current = selectOption(current, prompt, 2, false);
    expect(current.selected).toEqual([0]);
    // Native checkbox without explicit `checked` toggles.
    current = selectOption(current, prompt, 0);
    expect(current.selected).toEqual([]);
  });

  it('Other… toggling and custom text follow single/multi semantics', () => {
    const singlePrompt = single();
    let current = draft({ selected: [0] });
    current = toggleOther(current, singlePrompt, true);
    expect(current.selected).toEqual([]);
    expect(current.other).toBe(true);
    current = setCustomText(current, singlePrompt, '  custom  ');
    expect(current).toEqual({ selected: [], other: true, custom: '  custom  ' });
    current = selectOption(current, singlePrompt, 1, true);
    expect(current.other).toBe(false);
    // Turning Other off clears its text.
    current = toggleOther(draft({ other: true, custom: 'x' }), singlePrompt, false);
    expect(current).toEqual({ selected: [], other: false, custom: '' });

    const multiPrompt = single({ multiple: true });
    let multi = draft({ selected: [0, 2] });
    multi = toggleOther(multi, multiPrompt, true);
    expect(multi.selected).toEqual([0, 2]);
    expect(multi.other).toBe(true);
    multi = setCustomText(multi, multiPrompt, 'more');
    expect(multi).toEqual({ selected: [0, 2], other: true, custom: 'more' });
    // Typing non-empty custom text auto-activates Other even if it was off.
    multi = setCustomText(draft({ selected: [1], other: false }), multiPrompt, 'typed');
    expect(multi.other).toBe(true);
    expect(multi.selected).toEqual([1]);
  });

  it('ignores Other/custom when the question disables custom answers', () => {
    const prompt = single({ custom: false });
    expect(toggleOther(draft(), prompt, true)).toEqual({ selected: [], other: false, custom: '' });
    expect(setCustomText(draft(), prompt, 'abc')).toEqual({ selected: [], other: false, custom: '' });
  });
});

describe('draft validation', () => {
  it('requires an answer for single and multi questions', () => {
    expect(validateQuestionDraft(single(), draft())).toBe(
      'Select an option or type your own answer.',
    );
    expect(validateQuestionDraft(single({ multiple: true }), draft())).toBe(
      'Select at least one option or type your own answer.',
    );
    expect(validateQuestionDraft(single({ multiple: true }), draft({ other: true }))).toBe(
      'Type your own answer to continue.',
    );
    expect(validateQuestionDraft(single(), draft({ other: true }))).toBe(
      'Type your own answer, or choose an option.',
    );
  });

  it('accepts an option or custom text for single, and any combination for multi', () => {
    expect(validateQuestionDraft(single(), draft({ selected: [1] }))).toBeNull();
    expect(validateQuestionDraft(single(), draft({ other: true, custom: 'Delta' }))).toBeNull();
    expect(
      validateQuestionDraft(single({ multiple: true }), draft({ other: true, custom: 'More' })),
    ).toBeNull();
    expect(
      validateQuestionDraft(
        single({ multiple: true }),
        draft({ selected: [0, 2], other: true, custom: 'More' }),
      ),
    ).toBeNull();
    // Multi-select with Other checked but blank and an option chosen is valid:
    // the backend treats blank custom as absent.
    expect(
      validateQuestionDraft(single({ multiple: true }), draft({ selected: [0], other: true })),
    ).toBeNull();
    // Stale out-of-range indices are ignored; with no other input the question
    // is still unanswered.
    expect(validateQuestionDraft(single(), draft({ selected: [9] }))).toBe(
      'Select an option or type your own answer.',
    );
  });

  it('rejects oversized and control-character custom answers', () => {
    const long = 'x'.repeat(QUESTION_CUSTOM_MAX_CHARS + 1);
    expect(validateQuestionDraft(single(), draft({ other: true, custom: long }))).toBe(
      'Your answer must be at most 500 characters.',
    );
    expect(
      validateQuestionDraft(single(), draft({ other: true, custom: 'bad\u0007bell' })),
    ).toBe('Your answer contains characters that are not allowed.');
    // Newlines and tabs are allowed (the backend allows them too).
    expect(
      validateQuestionDraft(single(), draft({ other: true, custom: 'line one\nline\ttwo' })),
    ).toBeNull();
    // Exactly at the cap is fine.
    expect(
      validateQuestionDraft(single(), draft({ other: true, custom: 'x'.repeat(500) })),
    ).toBeNull();
  });

  it('rejects custom text when custom is disabled', () => {
    const prompt = single({ custom: false });
    expect(validateQuestionDraft(prompt, draft({ selected: [0], other: true, custom: 'x' }))).toBeNull();
    expect(validateQuestionDraft(prompt, draft({ other: true, custom: 'x' }))).toBe(
      'Select an option or type your own answer.',
    );
  });
});

describe('answer payload', () => {
  it('builds the exact answer_question payload for every question', () => {
    const pending = multiQuestion();
    let drafts = emptyDrafts(pending);
    expect(drafts).toHaveLength(2);
    drafts = drafts.map((entry, index) => {
      if (index === 0) return selectOption(entry, pending.questions[0]!, 1, true);
      return setCustomText(
        selectOption(selectOption(entry, pending.questions[1]!, 2, true), pending.questions[1]!, 0, true),
        pending.questions[1]!,
        '  SSO  ',
      );
    });
    const result = buildQuestionAnswers(pending, drafts);
    expect(result).toEqual({
      ok: true,
      answers: [
        { selected: [1], custom: null },
        { selected: [0, 2], custom: 'SSO' },
      ],
    });
    expect(draftsComplete(pending, drafts)).toBe(true);
  });

  it('prefers Other… over a stale single-select option and sorts multi indices', () => {
    const pending = multiQuestion();
    let drafts = emptyDrafts(pending);
    drafts[0] = { selected: [0], other: true, custom: '  Custom  ' };
    drafts[1] = { selected: [2, 0], other: false, custom: '' };
    const result = buildQuestionAnswers(pending, drafts);
    expect(result).toEqual({
      ok: true,
      answers: [
        { selected: [], custom: 'Custom' },
        { selected: [0, 2], custom: null },
      ],
    });
  });

  it('reports the first invalid question with its inline error', () => {
    const pending = multiQuestion();
    const drafts = emptyDrafts(pending);
    const first = buildQuestionAnswers(pending, drafts);
    expect(first).toEqual({
      ok: false,
      index: 0,
      error: 'Select an option or type your own answer.',
    });
    drafts[0] = { selected: [1], other: false, custom: '' };
    const second = buildQuestionAnswers(pending, drafts);
    expect(second).toEqual({
      ok: false,
      index: 1,
      error: 'Select at least one option or type your own answer.',
    });
    // A draft with the wrong length is treated as empty, never throws.
    expect(buildQuestionAnswers(pending, []).ok).toBe(false);
    expect(draftsComplete(pending, drafts)).toBe(false);
  });

  it('drops blank Other text from the payload (multi with selected options)', () => {
    const pending = multiQuestion();
    const drafts = emptyDrafts(pending);
    drafts[0] = { selected: [0], other: false, custom: '' };
    drafts[1] = { selected: [1], other: true, custom: '   ' };
    expect(buildQuestionAnswers(pending, drafts)).toEqual({
      ok: true,
      answers: [
        { selected: [0], custom: null },
        { selected: [1], custom: null },
      ],
    });
  });
});

describe('copy helpers', () => {
  it('gives progress and title copy for one vs several questions', () => {
    expect(questionProgress(0, 3)).toBe('1 of 3 questions');
    expect(questionProgress(2, 3)).toBe('3 of 3 questions');
    const pending = multiQuestion();
    expect(questionTitle(pending)).toBe('Questions');
    expect(questionTitle({ ...pending, questions: [single()] })).toBe('Question');
  });
});

describe('T69 question-arrival + Enter-key policy', () => {
  function stateWith(ids: string[]): QuestionsState {
    return {
      pending: ids.map((id) => ({ ...multiQuestion(), id })),
      busyId: null,
      error: null,
    };
  }

  it('treats only a not-yet-pending question-asked id as a new arrival (dedupe + reload race)', () => {
    const state = stateWith(['q-1']);
    expect(isNewQuestionArrival(state, 'q-1')).toBe(false);
    expect(isNewQuestionArrival(state, 'q-2')).toBe(true);
    expect(isNewQuestionArrival(initialQuestionsState(), 'q-1')).toBe(true);
    // A reconciled/reloaded pending queue already contains the id, so the
    // later duplicate event is not announced a second time.
    const reconciled = reconcileQuestions(initialQuestionsState(), [
      { ...multiQuestion(), id: 'q-reload' },
    ]);
    expect(isNewQuestionArrival(reconciled, 'q-reload')).toBe(false);
    expect(isNewQuestionArrival(reconciled, 'q-new')).toBe(true);
  });

  function action(overrides: Partial<QuestionEnterInput>): string {
    return questionEnterAction({
      key: 'Enter',
      submitKey: 'enter',
      target: 'other',
      ...overrides,
    });
  }

  it('Enter mode: Enter submits from options/text/other; buttons stay native; Shift+Enter selects or newlines', () => {
    for (const target of ['option', 'textarea', 'other'] as const) {
      expect(action({ target })).toBe('submit');
    }
    // Native button activation: Submit submits through the form, Skip skips.
    expect(action({ target: 'button' })).toBe('native');
    // OpenCode's other Enter: Shift+Enter selects an option or inserts a newline.
    expect(action({ target: 'option', shiftKey: true })).toBe('select');
    expect(action({ target: 'textarea', shiftKey: true })).toBe('native');
    expect(action({ target: 'other', shiftKey: true })).toBe('none');
  });

  it('ModEnter mode: plain Enter selects/newlines; ⌘/Ctrl+Enter always submits; buttons still submit', () => {
    expect(action({ submitKey: 'modEnter', target: 'option' })).toBe('select');
    expect(action({ submitKey: 'modEnter', target: 'textarea' })).toBe('native');
    expect(action({ submitKey: 'modEnter', target: 'other' })).toBe('none');
    expect(action({ submitKey: 'modEnter', target: 'button' })).toBe('native');
    for (const target of ['option', 'textarea', 'button', 'other'] as const) {
      expect(action({ submitKey: 'modEnter', target, metaKey: true })).toBe('submit');
      expect(action({ submitKey: 'modEnter', target, ctrlKey: true })).toBe('submit');
    }
    // Mod+Enter submits in Enter mode too (the preference only changes plain Enter).
    for (const target of ['option', 'textarea', 'button', 'other'] as const) {
      expect(action({ submitKey: 'enter', target, metaKey: true })).toBe('submit');
      expect(action({ submitKey: 'enter', target, ctrlKey: true, shiftKey: true })).toBe('submit');
    }
  });

  it('ignores non-Enter keys and Alt+Enter (never steals those chords)', () => {
    expect(action({ key: 'a' })).toBe('none');
    expect(action({ key: 'Tab' })).toBe('none');
    expect(action({ key: 'Escape' })).toBe('none');
    expect(action({ key: 'Enter', altKey: true, target: 'textarea' })).toBe('none');
    expect(action({ key: 'Enter', altKey: true, target: 'option' })).toBe('none');
    expect(action({ key: 'Enter', altKey: true, metaKey: true })).toBe('none');
  });
});
