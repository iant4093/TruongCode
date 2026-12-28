import { useId } from 'react';
import type { KeyboardEvent } from 'react';
import { ChevronDown } from 'lucide-react';
import type { ModelDto, ReasoningEffort, ReasoningVariantId } from '../contract';
import { formatTokenRate, modelDisplayName } from '../lib/format';
import { modelRelease } from '../lib/modelLabel';
import { modelCost } from '../lib/modelPicker';
import { modelLimits, validCapacity } from '../lib/modelLimits';
import { mediaConflict, mediaHints, type StagedMedia } from '../lib/inputMedia';
import { providerLabel } from '../lib/view';

const decimals = new Intl.NumberFormat('en-US', { maximumFractionDigits: 10 });

function visibleEffort(button: HTMLButtonElement): boolean {
  const content = button.closest('.model-details-content');
  if (!content || !button.isConnected || document.hidden ||
      button.closest('[hidden], [inert], [aria-hidden="true"]') ||
      getComputedStyle(content).display === 'none' || getComputedStyle(button).visibility !== 'visible') return false;
  const box = button.getBoundingClientRect();
  const pane = content.getBoundingClientRect();
  return box.top >= Math.max(0, pane.top) - 1 && box.bottom <= Math.min(window.innerHeight, pane.bottom) + 1 &&
    box.left >= Math.max(0, pane.left) - 1 && box.right <= Math.min(window.innerWidth, pane.right) + 1;
}

function moveEffort(event: KeyboardEvent<HTMLButtonElement>) {
  const plain = !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey &&
    !event.nativeEvent.isComposing && event.keyCode !== 229;
  if (event.key === 'Enter' || event.key === ' ') {
    if (event.repeat || !plain || !visibleEffort(event.currentTarget)) event.preventDefault();
    return;
  }
  if (!plain || !['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
  const buttons = Array.from(event.currentTarget.closest('ul')?.querySelectorAll('button') ?? []);
  const index = buttons.indexOf(event.currentTarget);
  if (index < 0) return;
  event.preventDefault();
  const step = event.key === 'ArrowUp' || event.key === 'ArrowLeft' ? -1 : 1;
  const next = event.key === 'Home' ? 0 : event.key === 'End' ? buttons.length - 1
    : (index + step + buttons.length) % buttons.length;
  buttons[next].focus({ preventScroll: true });
  buttons[next].scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
}

/** Only a live picker row can choose an effort. Saved preset details stay read-only. */
export function ModelDetails({ model, effort, staged, unavailable, expanded, onToggle, onChoose }: {
  model?: ModelDto;
  effort?: ReasoningEffort | null;
  staged?: StagedMedia;
  unavailable?: string;
  expanded: boolean;
  onToggle: () => void;
  onChoose?: (id: ReasoningVariantId) => void;
}) {
  const id = useId();
  const release = modelRelease(model?.release);
  const name = release?.name ?? (model && modelDisplayName(model.id));
  const media = mediaHints(model?.input_media);
  const conflict = model && staged && mediaConflict(model.input_media, staged);
  const features = [model?.supports_thinking && 'Thinking', model?.supports_caching && 'Prompt caching',
    model?.supports_fast && 'Fast mode'].filter(Boolean);
  const prices = model && modelCost(model) !== 'unknown';
  const limits = modelLimits(model);
  const variants = model && Array.isArray(model.reasoning_variants) && model.reasoning_variants.length > 0 && (
    <div className="model-details-effort">
      <span>{onChoose ? 'Select model with reasoning effort' : 'Reasoning effort'}</span>
      <ul key={JSON.stringify([model.id, model.provider, model.reasoning_variants, effort])}>
        {model.reasoning_variants.map((variant, index) => {
          if (!variant || typeof variant.label !== 'string') return null;
          const current = effort !== undefined && (effort ?? 'default') === variant.id;
          return (
            <li key={index} aria-current={current || undefined}>
              {onChoose ? (
                <button type="button" data-effort={variant.id} onKeyDown={moveEffort}
                  aria-label={`Use ${model.id} with ${variant.label} reasoning effort · ${providerLabel(model.provider)}`}
                  aria-current={current || undefined}
                  onClick={(event) => {
                    if (event.button === 0 && !event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey &&
                        visibleEffort(event.currentTarget)) onChoose(variant.id);
                  }}>
                  {variant.label}
                </button>
              ) : variant.label}
            </li>
          );
        })}
      </ul>
    </div>
  );
  return (
    <aside className="model-details" data-expanded={expanded} aria-label="Model details">
      <button className="model-details-toggle" type="button" aria-expanded={expanded}
        aria-controls={id} onClick={onToggle}>
        {onChoose ? 'Model details & effort' : 'Model details'}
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
            {onChoose && variants}
            <dl>
              <div><dt>Served by</dt><dd>{providerLabel(model.provider)}</dd></div>
              {release?.family && <div><dt>Family</dt><dd><bdi>{release.family}</bdi></dd></div>}
              {release && <div><dt>Released</dt><dd><time dateTime={release.released}>{release.released}</time></dd></div>}
              {model.supports_tools === false && <div><dt>Tools</dt><dd>Chat only</dd></div>}
              {!prices && <div><dt>Pricing</dt><dd>Unknown</dd></div>}
              {validCapacity(model.context_window) && (
                <div><dt>Context</dt><dd>{decimals.format(model.context_window)} tokens</dd></div>
              )}
              {limits && (
                <div><dt>Input limit</dt><dd>{decimals.format(limits.input)} tokens</dd></div>
              )}
              {validCapacity(model.max_output) && (
                <div><dt>Output limit</dt><dd>{decimals.format(model.max_output)} tokens</dd></div>
              )}
            </dl>
            {limits && validCapacity(model.context_window) && <p>Input and output share the context window.</p>}
            {prices && (
              <dl className="model-details-rates" aria-label="Price per million tokens">
                <div><dt>Input / 1M</dt><dd>{formatTokenRate(model.input_cost_per_mtok)}</dd></div>
                <div><dt>Output / 1M</dt><dd>{formatTokenRate(model.output_cost_per_mtok)}</dd></div>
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
            {!onChoose && variants}
          </>
        )}
      </div>
    </aside>
  );
}
