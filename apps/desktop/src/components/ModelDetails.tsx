import { useId, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import type { ModelDto, ReasoningEffort } from '../contract';
import { modelDisplayName } from '../lib/format';
import { modelRelease } from '../lib/modelSearch';
import { mediaConflict, mediaHints, type StagedMedia } from '../lib/inputMedia';
import { providerLabel } from '../lib/view';

const decimals = new Intl.NumberFormat('en-US', { maximumFractionDigits: 10 });

/** Read-only detail for either a live catalog row or its exact preset.
 * Missing catalog fields stay absent, including unpublished route costs. */
export function ModelDetails({ model, effort, staged, unavailable }: {
  model?: ModelDto;
  effort?: ReasoningEffort | null;
  staged?: StagedMedia;
  unavailable?: string;
}) {
  const id = useId();
  const [expanded, setExpanded] = useState(false);
  const release = modelRelease(model?.release);
  const name = release?.name ?? (model && modelDisplayName(model.id));
  const media = mediaHints(model?.input_media);
  const conflict = model && staged && mediaConflict(model.input_media, staged);
  const features = [model?.supports_thinking && 'Thinking', model?.supports_caching && 'Prompt caching',
    model?.supports_fast && 'Fast mode'].filter(Boolean);
  const prices = model && !model.pricing_unknown &&
    [model.input_cost_per_mtok, model.output_cost_per_mtok].every((n) => Number.isFinite(n) && n >= 0) &&
    (model.provider !== 'opencode' || model.input_cost_per_mtok > 0 || model.output_cost_per_mtok > 0);
  return (
    <aside className="model-details" data-expanded={expanded} aria-label="Model details">
      <button className="model-details-toggle" type="button" aria-expanded={expanded}
        aria-controls={id} onClick={() => setExpanded(!expanded)}>
        Model details
        {model && <span>{providerLabel(model.provider)}</span>}
        <ChevronDown size={14} aria-hidden="true" />
      </button>
      <div className="model-details-content" id={id} tabIndex={0} role="region"
        aria-label={name ? 'Details for ' + name : 'Model availability'}>
        {unavailable && <p className="model-details-unavailable">{unavailable}</p>}
        {model && (
          <>
            <strong><bdi>{name}</bdi></strong>
            <div className="model-details-id mono">{model.id}</div>
            <dl>
              <div><dt>Served by</dt><dd>{providerLabel(model.provider)}</dd></div>
              {release?.family && <div><dt>Family</dt><dd><bdi>{release.family}</bdi></dd></div>}
              {release && <div><dt>Released</dt><dd><time dateTime={release.released}>{release.released}</time></dd></div>}
              {model.supports_tools === false && <div><dt>Tools</dt><dd>Chat only</dd></div>}
              {model.pricing_unknown && <div><dt>Pricing</dt><dd>Unknown</dd></div>}
              {model.context_window > 0 && Number.isFinite(model.context_window) && (
                <div><dt>Context</dt><dd>{decimals.format(model.context_window)} tokens</dd></div>
              )}
              {model.max_output > 0 && Number.isFinite(model.max_output) && (
                <div><dt>Output limit</dt><dd>{decimals.format(model.max_output)} tokens</dd></div>
              )}
            </dl>
            {prices && (
              <dl aria-label="Price per million tokens">
                <div><dt>Input / 1M</dt><dd>{'$' + decimals.format(model.input_cost_per_mtok)}</dd></div>
                <div><dt>Output / 1M</dt><dd>{'$' + decimals.format(model.output_cost_per_mtok)}</dd></div>
              </dl>
            )}
            {(media.images || media.pdf || media.recordings || conflict) && (
              <dl>
                {media.images && <div><dt>Images</dt><dd>{media.images}</dd></div>}
                {media.pdf && <div><dt>PDF</dt><dd>{media.pdf}</dd></div>}
                {media.recordings && <div><dt>Recordings</dt><dd>{media.recordings}</dd></div>}
                {conflict && <div className="model-details-unavailable"><dt>Staged files</dt><dd>{conflict}</dd></div>}
              </dl>
            )}
            {features.length > 0 && <p>{features.join(' · ')}</p>}
            {model.reasoning_variants.length > 0 && (
              <div className="model-details-effort">
                <span>Reasoning effort</span>
                <ul>{model.reasoning_variants.map((variant) => (
                  <li key={variant.id} aria-current={effort !== undefined && (effort ?? 'default') === variant.id
                    ? 'true' : undefined}>{variant.label}</li>
                ))}</ul>
              </div>
            )}
          </>
        )}
      </div>
    </aside>
  );
}
