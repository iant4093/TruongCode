import { useLayoutEffect, useRef } from 'react';
import type { CustomModelSettings, GatewayReplacement, SetupModel, SetupProvider } from '../contract';
import { missingGatewayModels } from '../lib/onboarding';
import { gatewayEvidence, gatewaySources, type GatewayReview } from '../lib/gatewayDiscovery';

function PdfNotice({ rows }: { rows: CustomModelSettings[] }) {
  return rows.some((row) => row.pdf) && (
    <p className="onboarding-hint gateway-pdf-notice">
      The gateway may charge for processing PDFs on every request that includes them.
    </p>
  );
}

function Report({ row, context }: { row: CustomModelSettings; context: number | undefined }) {
  return <span><bdi dir="ltr">{row.id}</bdi><small>{gatewayEvidence(row, context)}</small></span>;
}

export function CustomModelReview({ review, rows, context, onChoose, existing }: {
  existing: boolean;
  review: GatewayReview;
  rows: CustomModelSettings[];
  context: number | undefined;
  onChoose: (ids: string[]) => void;
}) {
  const { selected } = review;
  const all = selected.length === rows.length;
  return (
    <section className="onboarding-section gateway-review" aria-labelledby="gateway-review-title">
      <div className="gateway-bar">
        <h3 className="onboarding-label" id="gateway-review-title">Reported model settings</h3>
        {rows.length > 1 && (
          <button type="button" className="button button-quiet"
            onClick={() => onChoose(all ? [] : rows.map((row) => row.id))}>
            {all ? 'Clear all' : 'Use all ' + rows.length}
          </button>
        )}
      </div>
      <p className="muted onboarding-hint">
        {gatewaySources[review.source]}. Check a model to use its settings. A reported context
        overrides the default above.{' '}
        {existing ? 'Matching models keep omitted settings on the same route. Saved input limits may be lower.' : 'Missing values use defaults.'}
        {' '}Prices are never imported.
      </p>
      <PdfNotice rows={rows} />
      <div className="onboarding-model-list gateway-models" role="group" aria-label="Settings to save">
        {rows.map((row) => {
          const checked = selected.includes(row.id);
          return (
            <label className="gateway-setting" key={row.id}>
              <input type="checkbox" checked={checked}
                onKeyDown={(event) => {
                  if (event.key !== 'Enter' || event.nativeEvent.isComposing) return;
                  event.preventDefault();
                  if (!event.repeat) event.currentTarget.click();
                }}
                onChange={() => onChoose(checked ? selected.filter((id) => id !== row.id) : [...selected, row.id])}
              />
              <Report row={row} context={context} />
            </label>
          );
        })}
      </div>
      <p className="muted onboarding-hint" role="status">
        {selected.length ? selected.length + ' of ' + rows.length + ' selected.'
          : existing ? 'No reported changes selected.' : 'All models use defaults.'}
        {' '}Editing the form clears these choices.
      </p>
    </section>
  );
}

export function CustomModelSummary({ source, rows, context, existing }: {
  existing: boolean;
  source: GatewayReview['source'];
  rows: CustomModelSettings[];
  context: number | undefined;
}) {
  return (
    <div className="gateway-summary">
      <details>
        <summary>Use reported settings for {rows.length} {rows.length === 1 ? 'model' : 'models'}</summary>
        <p className="muted onboarding-hint">
          {gatewaySources[source]}. Prices are not imported.
          {existing && ' Saved input limits may be lower.'}
        </p>
        <div className="onboarding-model-list gateway-models" tabIndex={0} role="region" aria-label="Reviewed model settings">
          {rows.map((row) => <div key={row.id} className="gateway-setting"><Report row={row} context={context} /></div>)}
        </div>
      </details>
      <PdfNotice rows={rows} />
    </div>
  );
}

type MissingModels = NonNullable<ReturnType<typeof missingGatewayModels>>;

function SavedName({ model }: { model: SetupModel }) {
  return <span>
    <bdi dir="ltr">{model.id}</bdi>
    {model.remote_id && <small>Gateway name <bdi dir="ltr">{model.remote_id}</bdi></small>}
  </span>;
}

function SavedNames({ models, label }: { models: SetupModel[]; label: string }) {
  if (!models.length) return null;
  return (
    <div className="onboarding-model-list gateway-models" role="region" tabIndex={0} aria-label={label}>
      {models.map((model) => (
        <div className="gateway-setting" key={model.id}><SavedName model={model} /></div>
      ))}
    </div>
  );
}

function IncludeSaved({ saved, disabled, onInclude }: {
  saved: MissingModels;
  disabled: boolean;
  onInclude: (ids: string[]) => void;
}) {
  if (!saved.missing.length) return null;
  if (saved.issue) return <p role="status" className="muted onboarding-hint">{saved.issue}</p>;
  return <>
    {(saved.aliases.length > 0 || saved.missing.some((model) => model.remote_id)) && (
      <p className="muted onboarding-hint">Uses gateway names in place of local aliases.</p>
    )}
    <button type="button" className="button" disabled={disabled}
      onClick={() => onInclude(saved.next)}>
      Include saved models
    </button>
  </>;
}

export function SavedGatewayModels({ saved, onInclude }: {
  saved: MissingModels;
  onInclude: (ids: string[]) => void;
}) {
  const missing = saved.missing.length;
  const aliases = saved.aliases.length;
  const omitted = new Set(saved.missing);
  const additional = saved.aliases.filter((model) => !omitted.has(model));
  // One action is enough when correcting the aliases would include every model.
  const canCorrect = aliases > 0 && (!missing || !!saved.issue || saved.corrected.length < saved.next.length);
  return (
    <div className="gateway-summary">
      <details>
        <summary>
          {missing > 0 && <>{missing} saved {missing === 1 ? 'model' : 'models'} missing from this list</>}
          {missing > 0 && aliases > 0 && ' · '}
          {aliases > 0 && <>{aliases} local model {aliases === 1 ? 'ID' : 'IDs'} entered</>}
        </summary>
        <SavedNames label="Missing saved models" models={saved.missing} />
        <SavedNames label="Duplicate local IDs" models={additional} />
      </details>
      {canCorrect && <>
        <p className="muted onboarding-hint">Replace local IDs and remove duplicates without adding omitted models.</p>
        <button type="button" className="button" onClick={() => onInclude(saved.corrected)}>Use gateway names</button>
      </>}
      <IncludeSaved saved={saved} disabled={false} onInclude={onInclude} />
    </div>
  );
}

export function GatewayReplacementReview({ change, provider, ids, approved, disabled, onApprove, onInclude }: {
  change: GatewayReplacement;
  provider: SetupProvider;
  ids: string[];
  approved: boolean;
  disabled: boolean;
  onApprove: (approved: boolean) => void;
  onInclude: (ids: string[]) => void;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => { heading.current?.focus(); }, [change]);
  const saved = missingGatewayModels(provider, ids);
  const removed = new Set(change.removedIds);
  const remapped = new Set(change.remappedIds);
  const changed = provider.models.filter((model) => removed.has(model.id) || remapped.has(model.id));
  return (
    <section className="onboarding-section gateway-review" aria-labelledby="gateway-change-heading">
      <h3 className="onboarding-label" tabIndex={-1} id="gateway-change-heading" ref={heading}>
        Review changes to <bdi dir="ltr">{change.provider}</bdi>
      </h3>
      <p className="onboarding-hint" id="gateway-change-impact">
        {change.endpointChanged && 'The destination for this provider will change. '}
        Existing chats may use a different model or provider. Nothing has been saved yet.
      </p>
      {changed.length > 0 && (
        <div className="onboarding-model-list gateway-models" role="region" tabIndex={0} aria-label="Models affected">
          {changed.map((model) => (
            <div className="gateway-setting" key={model.id}>
              <strong>{removed.has(model.id) ? 'Remove' : 'Redirect'}</strong>
              <SavedName model={model} />
            </div>
          ))}
        </div>
      )}
      {saved && <IncludeSaved saved={saved} disabled={disabled} onInclude={onInclude} />}
      <label className="gateway-setting">
        <input type="checkbox" checked={approved} disabled={disabled} aria-describedby="gateway-change-impact"
          onChange={(event) => onApprove(event.target.checked)} />
        <span>Apply these changes to the saved provider</span>
      </label>
    </section>
  );
}
