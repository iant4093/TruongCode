import { Check, ChevronRight } from 'lucide-react';
import type { PendingQuestion } from '../contract';
import { type QuestionDraft, questionProgress, validateQuestionDraft } from '../lib/questions';

interface ReviewProps {
  pending: PendingQuestion;
  drafts: QuestionDraft[];
  busy: boolean;
  onChoose: (index: number) => void;
}

export function QuestionSteps({
  pending, drafts, busy, onChoose, index, baseId,
}: ReviewProps & { index: number; baseId: string }) {
  const prompts = pending.questions;
  const answered = prompts.map((prompt, i) => validateQuestionDraft(prompt, drafts[i]) === null);
  const count = answered.filter(Boolean).length;
  return (
    <div className="question-steps">
      <div className="question-tabs" role="tablist" aria-label="Questions and answer review">
        {Array.from({ length: prompts.length + 1 }, (_, i) => {
          const selected = i === index;
          const prompt = prompts[i];
          const label = prompt
            ? [questionProgress(i, prompts.length), prompt.header, answered[i] ? 'Answered' : 'Unanswered']
                .filter(Boolean).join(' · ')
            : 'Review answers';
          return (
            <button key={i} type="button" role="tab" disabled={busy}
              id={baseId + '-step-' + i} aria-selected={selected}
              aria-controls={baseId + '-panel-' + i}
              className="question-step" data-answered={answered[i] || undefined}
              aria-label={label} title={label} tabIndex={selected ? 0 : -1}
              onClick={() => onChoose(i)}>
              {prompt ? i + 1 : 'Review'}
              {answered[i] && <Check size={12} strokeWidth={2} aria-hidden="true" />}
            </button>
          );
        })}
      </div>
      <span className="question-count" role="status">{count} of {prompts.length} answered</span>
    </div>
  );
}

export function QuestionReview({ pending, drafts, busy, onChoose }: ReviewProps) {
  return (
    <ol className="question-review" aria-label="Review answers">
      {pending.questions.map((prompt, index) => {
        const draft = drafts[index];
        const valid = validateQuestionDraft(prompt, draft) === null;
        const labels = draft.selected.map((i) => prompt.options[i].label);
        if (draft.other && draft.custom.trim()) labels.push(draft.custom.trim());
        return (
          <li key={index}>
            <button type="button" className="question-edit" disabled={busy} onClick={() => onChoose(index)}>
              <span className="question-review-index">{index + 1}</span>
              <span className="question-review-details">
                <span>{prompt.question}</span>
                {valid
                  ? labels.map((text, i) => <bdi key={i} className="question-review-value">{text}</bdi>)
                  : <span className="question-review-missing">Needs an answer</span>}
              </span>
              <span className="question-review-action">Edit</span>
              <ChevronRight size={15} strokeWidth={1.7} aria-hidden="true" />
            </button>
          </li>
        );
      })}
    </ol>
  );
}
