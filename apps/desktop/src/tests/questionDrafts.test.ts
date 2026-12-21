import { describe, expect, it } from 'vitest';
import type { PendingQuestion } from '../contract';
import { QuestionDrafts, questionForDisplay } from '../lib/questionDrafts';
import {
  checkedQuestionQueue, emptyDrafts, initialQuestionsState, isPendingQuestionPayload,
  questionNavigation, reconcileQuestions, sameQuestionRequest, upsertPendingQuestion,
  validateQuestionDraft,
} from '../lib/questions';

const request = (): PendingQuestion => ({
  id: 'q1', session_id: 'child', call_id: 'call', created_at: 100,
  questions: [{ header: 'Scope', question: 'Which?', options: [{ label: 'A' }], multiple: false, custom: true }],
});
const owner = { workspace: '/project', root: 'chat' };
const shown = { workspacePath: '/elsewhere', activeSessionId: 'other' };
const answer = () => ({ drafts: [{ selected: [], other: true, custom: 'Local note' }], index: 0 });

describe('Question drafts', () => {
  it('selects the current chat then its verified workers without changing arrival order', () => {
    const chat = { workspacePath: owner.workspace, activeSessionId: owner.root };
    const background = { ...request(), session_id: 'outside' };
    const worker = { ...request(), id: 'worker' };
    const direct = { ...request(), id: 'direct', session_id: 'chat' };
    const later = { ...direct, id: 'later' };
    const pending = [background, worker, direct, later];
    const resolve = (id: string) => id === 'outside' ? { ...owner, workspace: '/outside' } : owner;
    expect(questionForDisplay(pending, chat, resolve, null)).toBe(direct);
    expect(questionForDisplay(pending, chat, resolve, null, background)).toBe(background);
    expect(questionForDisplay(pending, chat, resolve, worker.id, direct)).toBe(worker);
    expect(questionForDisplay([background, worker], chat, resolve, null)).toBe(worker);
    expect(questionForDisplay([background, worker], chat, () => null, null)).toBe(background);
    expect(questionForDisplay([], chat, resolve, null, direct)).toBeNull();
    expect(pending).toEqual([background, worker, direct, later]);
  });

  it('retains even a hidden worker draft through a view change only for the verified owner', () => {
    const store = new QuestionDrafts();
    const pending = request();
    store.sync([pending], (id) => id === 'child' ? owner : null, shown, true);
    const first = store.get(pending)!;
    first.page = answer();
    store.sync([pending], () => ({ ...owner }), shown, false);
    store.sync([pending], () => owner, { workspacePath: '/project', activeSessionId: 'chat' }, true);
    expect(store.get(pending)).toBe(first);
    expect(first.page).toEqual(answer());
    expect(new QuestionDrafts().get(pending)).toBeUndefined();
    store.sync([], () => owner, shown, true);
    expect(first.page).toBeUndefined();
    expect(store.get(pending)).toBeUndefined();
  });

  it.each([
    null, { ...owner, root: 'moved' }, { ...owner, workspace: '/moved' },
  ])('drops an answer when its owner changes or becomes unverifiable (%j)', (changed) => {
    const store = new QuestionDrafts();
    const pending = request();
    store.sync([pending], () => owner, shown, true);
    const first = store.get(pending)!;
    first.page = answer();
    store.sync([pending], () => changed, shown, true);
    expect(first.page).toBeUndefined();
    expect(store.get(pending)?.key).not.toBe(first.key);
    store.sync([pending], () => owner, shown, true);
    expect(store.get(pending)?.page).toBeUndefined();
  });

  it('keeps an unverified request local to its current surface and retires it on hide or owner switch', () => {
    const store = new QuestionDrafts();
    const pending = request();
    const sync = (visible = true, display = shown) => store.sync([pending], () => null, display, visible);
    sync();
    store.get(pending)!.page = answer();
    sync();
    expect(store.get(pending)?.page).toEqual(answer());
    sync(true, { ...shown, activeSessionId: 'third' });
    expect(store.get(pending)?.page).toBeUndefined();
    store.get(pending)!.page = answer();
    sync(false);
    expect(store.get(pending)).toBeUndefined();
    sync();
    expect(store.get(pending)?.page).toBeUndefined();
  });

  it('restores only the identical pending object, never a replacement with the same id or payload', () => {
    const store = new QuestionDrafts();
    const pending = request();
    const other = { ...request(), id: 'q2' };
    store.sync([pending, other], () => owner, shown, true);
    store.get(pending)!.page = answer();
    store.sync([other, pending], () => owner, shown, true);
    expect(store.get(other)?.page).toBeUndefined();
    store.sync([pending, other], () => owner, shown, true);
    expect(store.get(pending)?.page).toEqual(answer());
    const replacement = structuredClone(pending);
    store.sync([replacement], () => owner, shown, true);
    expect(store.get(pending)).toBeUndefined();
    expect(store.get(replacement)?.page).toBeUndefined();
    store.get(replacement)!.page = answer();
    store.clear();
    expect(store.get(replacement)).toBeUndefined();
  });

  it('captures immutable question and option order and compares exact request semantics', () => {
    const source = request();
    const state = upsertPendingQuestion(initialQuestionsState(), source);
    const pending = state.pending[0];
    source.questions[0].options[0].label = 'Changed externally';
    expect(pending.questions[0].options[0].label).toBe('A');
    expect(Object.isFrozen(pending)).toBe(true);
    expect(Object.isFrozen(pending.questions)).toBe(true);
    expect(Object.isFrozen(pending.questions[0].options)).toBe(true);
    expect(Object.isFrozen(pending.questions[0].options[0])).toBe(true);
    const prompt = request().questions[0];
    const reordered = { ...pending, questions: [{ options: prompt.options, custom: prompt.custom, multiple: prompt.multiple, question: prompt.question, header: prompt.header }] };
    expect(checkedQuestionQueue([reordered], [pending])?.[0]).toBe(pending);
    for (const changed of [
      source, { ...pending, created_at: 9999 }, { ...pending, call_id: 'new' },
      { ...pending, session_id: 'new-owner' },
      { ...pending, questions: [{ ...prompt, multiple: true }] },
      { ...pending, questions: [{ ...prompt, custom: false }] },
      { ...pending, questions: [{ ...prompt, header: 'Reassigned' }] },
      { ...pending, questions: [{ ...prompt, options: [{ label: 'A', description: 'changed' }] }] },
    ]) {
      expect(sameQuestionRequest(pending, changed)).toBe(false);
      expect(checkedQuestionQueue([changed], [pending])).toBeUndefined();
      expect(reconcileQuestions(state, [changed])).not.toBe(state);
    }
    expect(emptyDrafts(pending)).toEqual([{ selected: [], other: false, custom: '' }]);
  });

  it('bounds the number of questions and options and refuses malformed labels and selection flags', () => {
    const pending = request();
    const prompt = pending.questions[0];
    expect(isPendingQuestionPayload({ ...pending, questions: Array(8).fill(prompt) })).toBe(true);
    expect(isPendingQuestionPayload({ ...pending, questions: Array(9).fill(prompt) })).toBe(false);
    for (const changes of [
      { multiple: 'no' }, { custom: 1 }, { header: {} },
      { options: Array(9).fill({ label: 'item' }) }, { options: [{ label: 'A', description: {} }] },
    ]) {
      expect(isPendingQuestionPayload({ ...pending, questions: [{ ...prompt, ...changes }] })).toBe(false);
    }
  });

  it('counts Unicode scalars and rejects C1 controls just like the host', () => {
    const prompt = request().questions[0];
    const validate = (custom: string) => validateQuestionDraft(prompt, { selected: [], other: true, custom });
    expect(validate('🌏'.repeat(500))).toBeNull();
    expect(validate('🌏'.repeat(501))).toContain('500');
    expect(validate('literal\u0085control')).toContain('not allowed');
  });

  it('bounds option and tab movement without wrapping or hijacking out-of-range digits', () => {
    expect(questionNavigation('ArrowLeft', 0, 3, true)).toBe(0);
    expect(questionNavigation('ArrowRight', 2, 3, true)).toBe(2);
    expect(questionNavigation('ArrowUp', 1, 3, true)).toBeUndefined();
    expect(questionNavigation('Home', 2, 3, true)).toBe(0);
    expect(questionNavigation('End', 0, 3, true)).toBe(2);
    expect(questionNavigation('2', 0, 3, true)).toBeUndefined();
    expect(questionNavigation('2', 0, 3, false)).toBe(1);
    expect(questionNavigation('0', 0, 3, false)).toBeUndefined();
    expect(questionNavigation('4', 0, 3, false)).toBeUndefined();
    expect(questionNavigation('9', 0, 9, false)).toBe(8);
    expect(questionNavigation('ArrowDown', 0, 0, false)).toBeUndefined();
  });
});
