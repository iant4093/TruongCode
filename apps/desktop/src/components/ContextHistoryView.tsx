import { useLayoutEffect, useRef, useState } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import type { TurnView } from '../lib/ledger';
import { formatCost } from '../lib/format';
import { ContextEstimate } from './ContextEstimate';
import { stepTarget, type StepTarget } from '../lib/contextStep';
import { StepInspector } from './StepInspector';
import {
  CONTEXT_VISIBLE_STEPS, contextIndex, contextTurn, type ContextEntry,
} from '../lib/contextHistory';

const exact = new Intl.NumberFormat('en-US');
const count = (n: number) => exact.format(n);

function reading(entry: ContextEntry) {
  if (entry.kind === 'compacted') return 'Context compacted';
  if (entry.kind === 'unreported') return 'Usage unavailable';
  return count(entry.used) + ' tokens' + (entry.model ? ' · ' + entry.model : '');
}

function stepPrice(cost: number | null) {
  if (cost === null) return 'Unavailable';
  return cost === 0 ? 'Unpriced' : formatCost(cost);
}

function chartReading(entry: ContextEntry) {
  const text = reading(entry);
  if (entry.kind === 'compacted' || entry.cost === undefined) return text;
  if (entry.cost === 0) return text + ' · No price reported';
  return text + (entry.cost === null ? ' · Cost unavailable' : ' · Estimated cost ' + stepPrice(entry.cost));
}

interface Props {
  entries: readonly ContextEntry[];
  turns: readonly TurnView[];
  onJump: (sample: ContextEntry, turn: string) => void;
  onOverview: () => void;
}

export function ContextHistoryView({ entries, turns, onJump, onOverview }: Props) {
  const chart = useRef<HTMLDivElement>(null);
  const [selected, select] = useState<ContextEntry | null>(null);
  const [details, inspect] = useState<StepTarget | null>(null);
  useLayoutEffect(() => {
    if (!details && chart.current) {
      const panel = chart.current.closest<HTMLElement>('.context-usage-dialog');
      if (panel) panel.scrollTop = 0;
      chart.current.focus({ preventScroll: true });
    }
  }, [details]);

  if (details) return <StepInspector target={details} entries={entries} turns={turns}
    onBack={() => inspect(null)} onJump={onJump} />;

  const last = entries.at(-1);
  if (!last) return (
    <>
      <p>No model steps are available in this chat.</p>
      <button type="button" className="button" onClick={onOverview}>Overview</button>
    </>
  );

  const lastIndex = entries.length - 1;
  const pinned = selected ? entries.indexOf(selected) : lastIndex;
  const index = pinned < 0 ? lastIndex : pinned;
  const entry = entries[index];
  const previous = entries[index - 1];
  const switched = entry.kind === 'step' && entry.model && previous?.kind === 'step' &&
    previous.model && entry.model !== previous.model;
  const turn = pinned >= 0 ? contextTurn(entry, turns) : null;
  const target = turn ? stepTarget(entry, entries, turns) : null;
  const start = Math.min(Math.floor(index / CONTEXT_VISIBLE_STEPS) * CONTEXT_VISIBLE_STEPS,
    Math.max(0, entries.length - CONTEXT_VISIBLE_STEPS));
  const visible = entries.slice(start, start + CONTEXT_VISIBLE_STEPS);
  const peak = Math.max(0, ...visible.map((item) => item.kind === 'step' ? item.used : 0));
  const choose = (next: number) => select(next >= lastIndex ? null : entries[Math.max(0, next)]);
  const current = 'Entry ' + count(entry.order) + ' of ' + count(last.order);

  return (
    <div className="context-history">
      <div className="context-history-actions">
        <button type="button" className="button" onClick={onOverview}>Overview</button>
        <button type="button" className="button" onClick={() => select(selected === null ? last : null)}
          aria-pressed={selected === null}>Follow latest</button>
      </div>
      <p id="context-chart-help">Context per model step, oldest first. Use the arrow keys to inspect a step.
        {last.order > entries.length && ' Only the latest ' + count(entries.length) + ' entries are kept.'}</p>
      <div className="context-history-scale">
        <span>Entries {count(visible[0].order)}–{count(visible[visible.length - 1].order)}</span>
        {peak > 0 && <span>Peak {count(peak)} tokens</span>}
      </div>
      <div className="context-history-controls">
        <button type="button" className="icon-button" aria-label="Previous reading" aria-disabled={index === 0}
          onClick={() => { if (index > 0) choose(index - 1); }}>
          <ChevronLeft size={16} aria-hidden="true" />
        </button>
        <div className="context-history-bars" role="slider" ref={chart} tabIndex={0}
          aria-label="Context history" aria-describedby="context-chart-help"
          aria-valuemin={entries[0].order} aria-valuemax={last.order} aria-valuenow={entry.order}
          aria-valuetext={current + ' · ' + chartReading(entry)}
          onKeyDown={(event) => {
            if (event.altKey || event.metaKey || event.ctrlKey || event.nativeEvent.isComposing) return;
            const next = contextIndex(event.key, index, entries.length);
            if (next === null) return;
            event.preventDefault();
            event.stopPropagation();
            choose(next);
          }}>
          {visible.map((item) => (
            <span key={item.order} className={'context-bar ' + item.kind} data-current={item === entry}
              aria-hidden="true" title={'Entry ' + count(item.order) + ' · ' + chartReading(item)}
              onClick={() => { chart.current?.focus({ preventScroll: true }); select(item === last ? null : item); }}>
              <i style={item.kind === 'step' ? { height: (100 * item.used / peak) + '%' } : undefined} />
            </span>
          ))}
        </div>
        <button type="button" className="icon-button" aria-label="Next reading" aria-disabled={index === lastIndex}
          onClick={() => { if (index < lastIndex) choose(index + 1); }}>
          <ChevronRight size={16} aria-hidden="true" />
        </button>
      </div>
      <div className="context-history-caption" role="status">
        <strong>{current}</strong>
        <span>{reading(entry)}</span>
        {switched && <span>Model changed since the previous step.</span>}
      </div>
      {pinned < 0 && <p role="alert">The selected reading left this history. Choose a step or follow the latest.</p>}
      {pinned >= 0 && entry.estimate && <ContextEstimate values={entry.estimate.values} />}
      {entry.kind === 'step' ? (
        <>
          <dl className="context-totals tabular">
            <div><dt>Catalog context limit</dt><dd>{entry.limit === null ? 'Unavailable' : count(entry.limit)}</dd></div>
            {entry.limits && <div><dt>Input limit</dt><dd>{count(entry.limits.input)}</dd></div>}
            {entry.limits?.output && <div><dt>Output limit</dt><dd>{count(entry.limits.output)}</dd></div>}
            <div><dt>Reported input</dt><dd>{count(entry.input)}</dd></div>
            <div><dt>Cache reads</dt><dd>{count(entry.read)}</dd></div>
            <div><dt>Cache writes</dt><dd>{count(entry.written)}</dd></div>
            <div><dt>Output</dt><dd>{count(entry.output)}</dd></div>
            <div><dt>Estimated step cost</dt><dd>{stepPrice(entry.cost)}</dd></div>
          </dl>
          <p>One model step. {entry.cache === 'separate' ? 'Cache counts are separate from input.'
            : entry.cache === 'included' ? 'Input includes cached tokens.'
            : 'The catalog does not specify how this model counts cached tokens.'}</p>
          {target && <button type="button" className="button context-step-open"
            onClick={() => { select(entry); inspect(target); }}>Inspect step</button>}
          {turn && <button type="button" className="button" onClick={() => onJump(entry, turn.id)}>
            Jump to message {turn.number}
          </button>}
        </>
      ) : <p>{entry.kind === 'compacted'
        ? 'Earlier messages were summarized. The next model step starts a new context reading.'
        : 'No usable provider counts are available for this response.'}
        {entry.kind === 'unreported' && entry.cost !== undefined && ' Estimated step cost · ' + stepPrice(entry.cost)}
      </p>}
    </div>
  );
}
