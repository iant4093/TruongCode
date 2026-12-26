import { useMemo, useRef, useState } from 'react';
import type { CompactionOverview, CompactionSettings, ModelDto } from '../contract';
import {
  compactionFields, compactionOverrides, compactionPreview, parseCompaction, sameCompaction, validCompaction,
  type CompactionFields,
} from '../lib/compactionSettings';
import { modelDisplayName } from '../lib/format';
import { modelName, modelRoutes } from '../lib/modelLabel';
import { groupModelsByProvider } from '../lib/settings';
import { modelDisplayLabel, providerLabel } from '../lib/view';
import { CatalogModelOptions, ToggleSwitch } from './SettingsPages';

export type CompactionResult = 'saved' | 'changed' | 'busy' | 'failed';

export interface CompactionControls {
  overview?: CompactionOverview;
  pending: boolean;
  loading: boolean;
  loadFailed: boolean;
  busy: boolean;
  locked: boolean;
  onRefresh: () => void;
  onSave: (expected: CompactionSettings, settings: CompactionSettings) => Promise<CompactionResult>;
}

const title = 'Conversation summaries';
const automatic = 'Automatic summaries';
const background = 'Prepare summaries in the background';

export function CompactionCard({ models, controls }: {
  models: readonly ModelDto[];
  controls: CompactionControls;
}) {
  const { overview, pending, loading, loadFailed, busy, locked } = controls;
  const groups = useMemo(() => groupModelsByProvider(models, '').groups, [models]);
  const routes = useMemo(() => modelRoutes(models), [models]);
  const [draft, setDraft] = useState<{ base: CompactionSettings; fields: CompactionFields } | null>(null);
  const [result, setResult] = useState<CompactionResult | null>(null);
  const submitting = useRef(false);
  if (loading || loadFailed || !validCompaction(overview)) {
    return (
      <div className="card settings-compaction" data-compaction-card>
        <div className="settings-card-title">{title}</div>
        <p className="muted">{loading ? 'Loading summary settings…' : 'Summary settings are unavailable.'}</p>
        {!loading && <button className="button button-quiet" type="button" disabled={pending} onClick={controls.onRefresh}>
          Retry
        </button>}
      </div>
    );
  }

  const { saved, effective } = overview;
  const fields = draft?.fields ?? compactionFields(saved);
  const { settings, bufferError, keepError } = parseCompaction(fields);
  const unavailable = saved.model !== null && !overview.model_available;
  const selected = fields.model ? routes.get(fields.model) : undefined;
  const missing = selected ? null : fields.model;
  const provider = selected ? providerLabel(selected.provider) : 'the selected provider';
  const unknownModel = fields.model !== null && fields.model !== saved.model && !selected;
  const overrides = compactionOverrides(overview);
  const nativeProvider = overview.native_routes.find((route) => route.active)?.provider;
  const disconnected = Array.from(new Set(overview.native_routes.filter((route) => !route.ready).map((route) => route.provider)));
  const stale = draft && (!sameCompaction(draft.base, saved) ||
    fields.native_models.some((id) => !overview.native_available.includes(id) ||
      (!overview.native_routes.some((route) => route.model === id && route.ready) && !saved.native_models.includes(id))));
  const disabled = busy || locked || pending || !!stale;
  const saveDisabled = disabled || unknownModel || !settings || sameCompaction(settings, saved);
  const hint = pending ? 'Saving summary settings…'
    : stale ? 'Global settings changed. Review the latest defaults before saving.'
    : result === 'changed' ? 'Could not confirm the save. Review the current defaults before retrying.'
    : busy || result === 'busy' ? 'Wait for running turns to finish before saving.'
    : locked ? 'Wait for the current operation to finish.'
    : result === 'failed' ? 'Could not save summary settings. Review your choices and try again.'
    : result === 'saved' ? 'Saved global summary settings.' : null;

  function change(patch: Partial<CompactionFields>) {
    if (disabled || submitting.current) return;
    setDraft({ base: draft?.base ?? saved, fields: { ...fields, ...patch } });
    setResult(null);
  }

  async function save() {
    if (saveDisabled || !settings || submitting.current) return;
    submitting.current = true;
    setResult(null);
    try {
      const status = await controls.onSave(saved, settings);
      if (status === 'saved') setDraft(null);
      setResult(status);
    } catch {
      setResult('failed');
    } finally {
      submitting.current = false;
    }
  }

  return (
    <section className="card settings-compaction" aria-label={title} aria-busy={pending} data-compaction-card>
      <div className="settings-card-title">{title}</div>
      <p className="muted">Set global defaults for summarizing older messages to free up context.</p>
      <div className="compaction-preview" data-compaction-preview>
        <strong>Current workspace</strong>
        <p>{compactionPreview(overview)}</p>
        {nativeProvider
          ? <p>Native {providerLabel(nativeProvider)} compaction · background summaries off for this model</p>
          : <p>Summary model · {effective.model ? modelDisplayLabel(models, effective.model, 'route') : unavailable ? 'Chat model' : 'Automatic'}</p>}
        {overrides.length > 0 && <p>Project settings override {overrides.join(', ')}.</p>}
      </div>
      {unavailable && (
        <p className="compaction-warning">The saved model is unavailable. Summaries use the chat model for now.
          Choose Automatic to clear the custom model.</p>
      )}
      <div className="compaction-line">
        <label htmlFor="compaction-model">Summary model</label>
        <select id="compaction-model" className="text-input" value={fields.model ?? ''} title={fields.model ?? undefined}
          disabled={disabled} aria-describedby="compaction-routing"
          onChange={(event) => change({ model: event.target.value || null })}>
          <option value="">Automatic</option>
          <CatalogModelOptions groups={groups} />
          {missing && <option value={missing} disabled>{modelDisplayName(missing)} (unavailable)</option>}
        </select>
      </div>
      <p className="muted" id="compaction-routing">
        {fields.model
          ? `When available, ${provider} receives conversation content, including tool results, and may charge for summaries.`
          : 'Automatic uses the Explore model when configured, otherwise the chat model.'}
      </p>
      {unknownModel && <p className="compaction-warning">Choose an available model or Automatic.</p>}
      <div className="compaction-line">
        <span>{automatic}</span>
        <ToggleSwitch label={automatic} checked={fields.automatic} disabled={disabled}
          onChange={(value) => change({ automatic: value })} />
      </div>
      <div className="compaction-line">
        <span>{background}</span>
        <ToggleSwitch label={background} descriptionId="compaction-cost" checked={fields.background}
          disabled={disabled || !fields.automatic} onChange={(value) => change({ background: value })} />
      </div>
      <p className="muted" id="compaction-cost">{fields.automatic
        ? 'Background summaries can use extra tokens, even if a chat ends early.'
        : 'Manual summaries remain available. Background summaries pause while automatic summaries are off.'}</p>
      {(overview.native_available.length > 0 || overview.native_hidden) && (
        <details className="compaction-native">
          <summary>Native compaction · {fields.native_models.length} selected</summary>
          <p id="compaction-native-info" className="muted">
            Selected models send older messages and tool results to their own provider for a billed compaction request.
            TruongCode saves the returned context locally, including retained input and encrypted state.
            These models skip the summary model and background summaries. Switching models or turning this off restores the saved conversation.
          </p>
          {disconnected.map((id) => (
            <p className="compaction-warning" key={id}>Connect {providerLabel(id)} to enable native compaction for its models.</p>
          ))}
          {overview.native_hidden && <p className="muted">Settings for unavailable models are preserved.</p>}
          {overview.native_routes.map(({ model: id, provider: vendor, ready }) => {
            const enabled = fields.native_models.includes(id);
            const model = routes.get(id);
            const label = model ? modelName(model, 'route') : modelDisplayName(id);
            return (
              <div className="compaction-line" key={id}>
                <span>{providerLabel(vendor)} / {label}</span>
                <ToggleSwitch label={'Native compaction for ' + label}
                  descriptionId="compaction-native-info" checked={enabled}
                  disabled={disabled || (!enabled && !ready)}
                  onChange={(on) => change({ native_models: on
                    ? [...fields.native_models, id] : fields.native_models.filter((model) => model !== id) })} />
              </div>
            );
          })}
        </details>
      )}
      <div className="compaction-fields">
        <label>Recent tokens to keep
          <input className="text-input" inputMode="numeric" placeholder="Default" value={fields.keep}
            disabled={disabled} aria-invalid={keepError} aria-describedby={keepError ? 'keep-error' : 'compaction-budget'}
            onChange={(event) => change({ keep: event.target.value })} />
        </label>
        <label>Reserve tokens or %
          <input className="text-input" placeholder="Default" value={fields.buffer}
            disabled={disabled} aria-invalid={bufferError} aria-describedby={bufferError ? 'reserve-error' : 'compaction-budget'}
            onChange={(event) => change({ buffer: event.target.value })} />
        </label>
      </div>
      {keepError && <p id="keep-error" className="compaction-warning">Use a whole number from 0 to 4,294,967,295.</p>}
      {bufferError && <p id="reserve-error" className="compaction-warning">
        Enter 0 to 4,294,967,295 whole tokens or a percentage from 1% to below 100%, such as 12.5%.
      </p>}
      <p className="muted" id="compaction-budget">
        Keep recent turns within a token target. Reserve space before automatic summaries.
        Leave a field blank for the configured default. Zero is an explicit token count.
      </p>
      <div className="compaction-actions">
        <span role="status" className="muted">{hint}</span>
        {draft && <button type="button" className="button button-quiet" disabled={pending}
          onClick={() => { setDraft(null); setResult(null); }}>{stale ? 'Use latest' : 'Discard edits'}</button>}
        <button type="button" className="button button-primary" disabled={saveDisabled}
          aria-describedby="compaction-routing compaction-cost" onClick={() => void save()}>Save defaults</button>
      </div>
    </section>
  );
}
