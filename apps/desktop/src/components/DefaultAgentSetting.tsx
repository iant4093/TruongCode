import { useLayoutEffect, useRef, useState } from 'react';
import type { ModelDto, NewChatAgentSettings } from '../contract';
import type { DefaultAgentControl, DefaultAgentFailure } from '../lib/settings';
import { modelDisplayLabel } from '../lib/view';
import { Spinner } from './ui';

const failures: Record<DefaultAgentFailure, string> = {
  changed: 'The new chat choices changed. Refresh Settings and choose the agent again.',
  busy: 'Wait for running chats to finish before changing the default agent.',
  model: 'Choose a configured model for this mode before changing the default agent.',
  failed: 'Could not confirm the new chat default. Refresh Settings and try again.',
};

function label(id: string) {
  return id === 'build' ? 'Build' : id === 'plan' ? 'Plan' : id;
}

export function DefaultAgentSetting({ control, models, onRetry }: {
  control: DefaultAgentControl;
  models: readonly ModelDto[];
  onRetry: () => void;
}) {
  const { review, pending, locked, busy } = control;
  const [draft, setDraft] = useState<{
    review: NewChatAgentSettings; id: string; error?: DefaultAgentFailure;
  } | null>(null);
  const picker = useRef<HTMLSelectElement>(null);
  const retry = useRef<HTMLButtonElement>(null);
  const restoreFocus = useRef(false);
  const active = draft?.review === review ? draft : null;
  const id = active?.id ?? review?.selected ?? '';
  const choice = review?.choices.find(entry => entry.id === id);
  const model = choice?.model_id;
  const route = model && models.some(entry => entry.id === model)
    ? modelDisplayLabel(models, model) : model;
  const error = active?.error;
  const refresh = !review || error === 'changed' || error === 'failed';
  const disabled = pending || locked || busy;
  const dirty = !!choice && choice.id !== review?.selected;

  useLayoutEffect(() => {
    if (disabled || !restoreFocus.current) return;
    restoreFocus.current = false;
    if (document.activeElement === document.body && !document.querySelector('[aria-modal="true"]')) {
      (refresh ? retry : picker).current?.focus({ preventScroll: true });
    }
  }, [disabled, draft, review, refresh]);

  async function save() {
    if (!review || !dirty || disabled || refresh) return;
    restoreFocus.current = true;
    const failed = await control.save(review, id);
    setDraft(failed ? { review, id, error: failed } : null);
  }

  return (
    <div className="card" data-default-agent="">
      <div className="card-body stack">
        <div>
          <label htmlFor="new-chat-agent" className="settings-card-title">Default agent for new chats</label>
          <p id="new-chat-agent-help" className="muted settings-pref-desc">
            Applies across projects. Plan is read-only. Existing chats keep their current agent.
          </p>
        </div>
        <div className="row-wrap">
          <div className="settings-pref-copy">
            <select id="new-chat-agent" ref={picker} className="text-input settings-select"
              aria-describedby="new-chat-agent-help new-chat-agent-status" disabled={disabled || refresh}
              value={id} onChange={event => {
                const selected = event.target.value;
                if (!review || disabled || refresh || !review.choices.some(item => item.id === selected)) return;
                setDraft({ review, id: selected });
              }}>
              {review?.selected == null && <option value="" disabled>Unavailable</option>}
              {review?.choices.map(entry => <option key={entry.id} value={entry.id}>{label(entry.id)}</option>)}
            </select>
          </div>
          {refresh ? (
            <button type="button" ref={retry} className="button" disabled={disabled} onClick={() => {
              restoreFocus.current = true;
              setDraft(null);
              onRetry();
            }}>Refresh Settings</button>
          ) : (
            <button type="button" className="button button-primary" onClick={save}
              disabled={!dirty || disabled} aria-busy={pending || undefined}>
              {pending ? <><Spinner size={13} /> Saving…</> : 'Save default'}
            </button>
          )}
        </div>
        <p id="new-chat-agent-status" className="muted settings-pref-desc" role="status">
          {busy ? failures.busy : !review ? 'Refresh to see the available agents.'
            : !choice ? 'This default is unavailable here. Choose Build to reset it or select another agent.'
            : route ? 'Model in this project · ' + route
            : 'The model may vary by project.'}
        </p>
        {error && <div className="error-banner" role="alert">{failures[error]}</div>}
      </div>
    </div>
  );
}
