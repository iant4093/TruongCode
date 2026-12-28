import { useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { FileJson } from 'lucide-react';
import { pickOpenCodeSettingsFile, previewOpenCodeSettings } from '../contract';
import type { OpenCodeSettingKey, OpenCodeSettingsPreview } from '../contract';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { agentNotices, checkedPreview, importLabels, selectedSettings, settingValue } from '../lib/openCodeSettings';

export interface OpenCodeSettingsControls {
  workspacePath: string;
  owner: symbol | null;
  blocked: boolean;
  begin: () => symbol | null;
  current: (owner: symbol) => boolean;
  close: (owner: symbol) => void;
  apply: (owner: symbol, reviewId: string, selected: OpenCodeSettingKey[]) => Promise<boolean>;
}

type Step =
  | { phase: 'picking' | 'reading' | 'unavailable' | 'failed'; owner: symbol }
  | { phase: 'review' | 'applying'; owner: symbol; review: OpenCodeSettingsPreview };

export function OpenCodeSettings({ controls }: { controls: OpenCodeSettingsControls }) {
  const [step, setStep] = useState<Step | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const mounted = useRef(false);
  const submitting = useRef<symbol | null>(null);
  const restore = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  // Revocation is immediate, even if a stale picker or review resolves
  // after returning to the exact same project and settings tab.
  const active = step?.owner === controls.owner ? step : null;
  useLayoutEffect(() => {
    if (active) return;
    if (step) setStep(null);
    if (!restore.current || controls.blocked) return;
    restore.current = false;
    if (document.activeElement === document.body && !document.querySelector('[aria-modal="true"]')) {
      trigger.current?.focus({ preventScroll: true });
    }
  }, [active, step, controls.blocked]);

  async function choose() {
    if (controls.blocked) return;
    const owner = controls.begin();
    if (!owner) return;
    restore.current = true;
    setStep({ phase: 'picking', owner });
    const current = () => mounted.current && controls.current(owner);
    try {
      const path = await pickOpenCodeSettingsFile();
      if (!current()) return;
      if (path === null) {
        controls.close(owner);
        return;
      }
      setStep({ phase: 'reading', owner });
      const data = await previewOpenCodeSettings(controls.workspacePath, path);
      if (!current()) return;
      const review = checkedPreview(data);
      setStep(review ? { phase: 'review', owner, review } : { phase: 'unavailable', owner });
    } catch {
      if (current()) setStep({ phase: 'unavailable', owner });
    }
  }

  async function apply(keys: OpenCodeSettingKey[]) {
    if (!active || active.phase !== 'review' || controls.blocked || submitting.current ||
        !controls.current(active.owner)) return;
    const { owner, review } = active;
    const selected = selectedSettings(review, keys);
    if (!selected) return;
    submitting.current = owner;
    setStep({ phase: 'applying', owner, review });
    try {
      const saved = await controls.apply(owner, review.review_id, selected);
      if (!saved && mounted.current && controls.current(owner)) setStep({ phase: 'failed', owner });
    } finally {
      submitting.current = null;
    }
  }

  return (
    <>
      <button type="button" className="button button-quiet" data-opencode-settings
        ref={trigger} disabled={controls.blocked || !!active} aria-haspopup="dialog"
        title={controls.blocked ? 'Wait for changes and active chats to finish.' : 'Review agent, model and summary preferences from a JSON or JSONC file'}
        onClick={() => void choose()}>
        <FileJson size={14} aria-hidden="true" />Choose OpenCode config
      </button>
      {active && createPortal(
        <Review step={active}
          onCancel={() => { if (!submitting.current) controls.close(active.owner); }}
          onRetry={() => {
            if (!controls.current(active.owner) || submitting.current) return;
            controls.close(active.owner);
            void choose();
          }}
          onApply={(keys) => void apply(keys)} />,
        document.body,
      )}
    </>
  );
}

function Review({ step, onCancel, onRetry, onApply }: {
  step: Step;
  onCancel: () => void;
  onRetry: () => void;
  onApply: (keys: OpenCodeSettingKey[]) => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const [selection, setSelection] = useState<OpenCodeSettingKey[]>([]);
  const applying = step.phase === 'applying';
  const review = 'review' in step ? step.review : null;
  const empty = review?.choices.length === 0;
  const retry = step.phase === 'unavailable' || step.phase === 'failed' ||
    (review && !review.choices.some((entry) => entry.ready));
  useDialogKeyboard(panel, { blocked: () => applying, onCancel });
  useLayoutEffect(() => {
    const dialog = panel.current;
    if (!dialog) return;
    if (!review) setSelection([]);
    const first = dialog.querySelector<HTMLElement>('input:enabled, [data-import-retry]');
    (first ?? dialog).focus();
  }, [step.phase, review]);

  return (
    <div className="modal-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget && !applying) onCancel();
    }}>
      <div className="panel confirm-dialog settings-import-dialog" ref={panel}
        role="dialog" aria-modal="true" aria-busy={applying} aria-labelledby="settings-import-title"
        aria-describedby={review ? 'settings-import-purpose' : undefined} tabIndex={-1}
        onKeyDown={(event) => {
          // WebKit can skip every checkbox and button when keyboard navigation
          // is off. Keep intermediate steps inside the shared dialog trap.
          if (event.key !== 'Tab' || event.defaultPrevented || event.nativeEvent.isComposing) return;
          event.preventDefault();
          const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('input:enabled, button:enabled'));
          const index = controls.findIndex((el) => el === document.activeElement);
          const next = index < 0 ? 0 : (index + (event.shiftKey ? -1 : 1) + controls.length) % controls.length;
          controls[next]?.focus();
        }}>
        <h3 className="settings-page-title" id="settings-import-title">Review OpenCode settings</h3>
        <div className="settings-import-scroll">
          {step.phase === 'picking' && <p role="status">Choose a JSON or JSONC file…</p>}
          {step.phase === 'reading' && <p role="status">Checking agent, model and summary preferences…</p>}
          {step.phase === 'unavailable' && (
            <p role="alert">Could not review this file. Choose a local OpenCode JSON or JSONC file up to 2 MiB.</p>
          )}
          {step.phase === 'failed' && (
            <p role="alert">Could not confirm the changes. Choose the file again to check the current settings.</p>
          )}
          {review && (
            <>
              <p id="settings-import-purpose">
                Selected changes apply globally. Project overrides still apply. Different providers may receive
                chat content. Background summaries can use extra tokens and incur charges.
              </p>
              <p className="muted">{empty ? 'No changes available. ' : ''}
                {review.unchanged} unchanged · {review.skipped} skipped
              </p>
              {review.default_agent_notice && <p>{agentNotices[review.default_agent_notice]}</p>}
              {review.choices.map(({ key, value, current, ready }) => (
                <label key={key} className="settings-import-row">
                  <input type="checkbox" checked={selection.includes(key)} disabled={!ready || applying}
                    aria-labelledby={'setting-name-' + key} aria-describedby={'setting-detail-' + key}
                    onChange={(event) => {
                      if (applying || !ready) return;
                      setSelection(event.currentTarget.checked ? [...selection, key] : selection.filter((id) => id !== key));
                    }} />
                  <span>
                    <strong id={'setting-name-' + key}>{importLabels[key]}</strong>
                    <span id={'setting-detail-' + key} className="settings-import-detail">
                      <span>Current <bdi>{settingValue(key, current)}</bdi></span>
                      <span>From OpenCode <bdi>{settingValue(key, value)}</bdi></span>
                      {key === 'default_agent' && (
                        <span>Applies to new chats without an explicit choice. Build and Plan must keep the same
                          model. Custom agents and permissions stay unchanged.</span>
                      )}
                      {!ready && <span>Connect this provider before importing its model.</span>}
                    </span>
                  </span>
                </label>
              ))}
            </>
          )}
        </div>
        <div className="settings-import-actions">
          <button type="button" className="button button-quiet" onClick={onCancel} disabled={applying}>
            Cancel
          </button>
          {retry ? (
            <button type="button" className="button button-primary" data-import-retry onClick={onRetry}>
              {review ? 'Choose another file' : 'Choose file again'}
            </button>
          ) : review && (
            <button type="button" className="button button-primary" disabled={applying || !selection.length}
              onClick={() => onApply(selection)}>
              {applying ? 'Applying…' : 'Apply selected (' + selection.length + ')'}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
