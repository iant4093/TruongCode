import type { CustomModelSettings } from '../contract';
import { gatewayEvidence, gatewaySources, type GatewayReview } from '../lib/gatewayDiscovery';

function PdfNotice({ rows }: { rows: CustomModelSettings[] }) {
  return rows.some((row) => row.pdf) && (
    <p className="onboarding-hint gateway-pdf-notice">
      The gateway may charge for processing PDFs on every request that includes them.
    </p>
  );
}

function Report({ row, context }: { row: CustomModelSettings; context: number }) {
  return <span><bdi dir="ltr">{row.id}</bdi><small>{gatewayEvidence(row, context)}</small></span>;
}

export function CustomModelReview({ review, rows, context, onChoose }: {
  review: GatewayReview;
  rows: CustomModelSettings[];
  context: number;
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
        overrides the default above. Missing values use defaults. Prices are never imported.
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
        {selected.length ? selected.length + ' of ' + rows.length + ' selected.' : 'All models use defaults.'}
        {' '}Editing the form clears these choices.
      </p>
    </section>
  );
}

export function CustomModelSummary({ source, rows, context }: {
  source: GatewayReview['source'];
  rows: CustomModelSettings[];
  context: number;
}) {
  return (
    <div className="gateway-summary">
      <details>
        <summary>Use reported settings for {rows.length} {rows.length === 1 ? 'model' : 'models'}</summary>
        <p className="muted onboarding-hint">{gatewaySources[source]}. Prices are not imported.</p>
        <div className="onboarding-model-list gateway-models" tabIndex={0} role="region" aria-label="Reviewed model settings">
          {rows.map((row) => <div key={row.id} className="gateway-setting"><Report row={row} context={context} /></div>)}
        </div>
      </details>
      <PdfNotice rows={rows} />
    </div>
  );
}
