import { useLayoutEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';
import { getContextMenuRequest } from './ContextMenu';
import { useDialogKeyboard } from '../lib/dialogKeyboard';
import { formatCost, formatTokens } from '../lib/format';
import { ContextHistoryView } from './ContextHistoryView';
import { ContextEstimate } from './ContextEstimate';
import type { ContextEntry } from '../lib/contextHistory';
import type { TurnView } from '../lib/ledger';
import type { UsageDetails } from '../lib/contextUsage';

const exact = new Intl.NumberFormat('en-US');
const count = (value: number) => exact.format(value);

function reading(details: UsageDetails): string {
  const { last, fraction, changed, used } = details;
  if (last.status === 'compacted') return 'Context compacted. Waiting for the next model response.';
  if (changed) return 'Model changed. Waiting for a new context reading.';
  if (last.status === 'measured' && last.uncertain) return 'Context usage is uncertain because input may include cached tokens.';
  if (used === null) return 'Context usage has not been reported.';
  if (fraction === null) return count(used) + ' tokens in the last context';
  if (used > details.limit) {
    const over = used - details.limit;
    return count(over) + (over === 1 ? ' token' : ' tokens') + ' over the context limit';
  }
  const percent = fraction > 0 && fraction < 0.01 ? '<1' : String(Math.floor((used * 100) / details.limit));
  return percent + '% of context used';
}

function tokenSummary({ counts, total }: UsageDetails) {
  const notes: string[] = [];
  if (counts.missing) notes.push(count(counts.missing) +
    (counts.missing === 1 ? ' response has' : ' responses have') + ' incomplete token counts.');
  if (counts.ambiguousCache) notes.push('Totals exclude cache counts that may already be included in input.');
  const partial = notes.length > 0;
  const missing = partial && total === 0;
  return {
    partial, note: notes.join(' '),
    title: count(total) + ' session tokens' + (partial ? ' recorded' : ''),
    compact: missing ? '—' : formatTokens(total) + (partial ? ' recorded' : ''),
    value: (n: number) => missing ? 'Unavailable' : count(n),
  };
}

function priceSummary({ price, cost }: UsageDetails) {
  const { status, unpriced, missing } = price;
  const notes: string[] = [];
  if (unpriced) notes.push(count(unpriced) + (unpriced === 1 ? ' step' : ' steps') + ' without a reported price.');
  if (missing) notes.push(count(missing) + (missing === 1 ? ' response has' : ' responses have') + ' no cost report.');
  if (price.invalid) notes.push('A reported cost was invalid.');
  const value = status === 'unavailable' ? 'Unavailable' : status === 'unpriced' ? 'Unpriced' : formatCost(cost);
  const partial = status === 'partial';
  const label = partial ? 'Partial cost estimate'
    : price.bounded && status === 'reported' ? 'Recorded cost estimate' : 'Estimated chat cost';
  const title = status === 'empty' ? 'No model usage yet'
    : partial ? 'Partial estimate, ' + value + ' recorded'
    : status === 'unavailable' ? 'Cost unavailable'
    : status === 'unpriced' ? 'No price reported' : value + ' ' + label.toLowerCase();
  return { title, label, value, note: notes.join(' '), compact: partial ? value + ' partial' : value };
}

function Ring({ details }: { details: UsageDetails }) {
  const fill = details.fraction;
  return (
    <svg className="context-ring" width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
      <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" opacity="0.28"
        strokeWidth="2" strokeDasharray={fill === null ? '2 2' : undefined} />
      {fill !== null && (
        <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="2"
          pathLength="100" strokeDasharray={[100 * fill, 100].join(' ')} transform="rotate(-90 8 8)" />
      )}
    </svg>
  );
}

export function ContextMeter({ details, open, onOpen }: {
  details: UsageDetails;
  open: boolean;
  onOpen: (anchor: HTMLButtonElement) => void;
}) {
  const price = priceSummary(details);
  const tokens = tokenSummary(details);
  const title = [reading(details), tokens.title, tokens.note, price.title, price.note]
    .filter(Boolean).join(' · ');
  return (
    <button type="button" className="session-usage context-meter tabular" title={title}
      aria-label={'Context and usage. ' + title} aria-haspopup="dialog" aria-expanded={open}
      onClick={(event) => onOpen(event.currentTarget)}>
      <Ring details={details} />
      <span className="context-price">
        {tokens.compact} <span className="session-usage-sep" aria-hidden="true">·</span> {price.compact}
      </span>
    </button>
  );
}

export function UsageDialog({ details, entries, turns, onJump, onClose, onCompact, onWorkspace }: {
  entries: readonly ContextEntry[];
  turns: readonly TurnView[];
  onJump: (entry: ContextEntry, turn: string) => void;
  details: UsageDetails;
  onClose: () => void;
  onCompact?: () => void;
  onWorkspace?: () => void;
}) {
  const panel = useRef<HTMLDivElement>(null);
  const close = useRef<HTMLButtonElement>(null);
  useDialogKeyboard(panel, { blocked: () => getContextMenuRequest() !== null, onCancel: onClose });
  const history = useRef<HTMLButtonElement>(null);
  const [inspect, setInspect] = useState(false);
  const back = useRef(false);
  useLayoutEffect(() => {
    if (panel.current) panel.current.scrollTop = 0;
    if (!inspect) (back.current ? history.current ?? close.current : close.current)?.focus();
    back.current = inspect;
  }, [inspect]);
  const { policy, used, limit, last, changed } = details;
  const price = priceSummary(details);
  const tokens = tokenSummary(details);
  const estimate = entries.at(-1)?.estimate;
  const trigger = policy?.trigger_tokens;
  const showAuto = trigger !== undefined && trigger !== null && limit > 0;
  return (
    <div className="modal-backdrop" onMouseDown={(event) => {
      if (event.target === event.currentTarget) onClose();
    }}>
      <div className="panel confirm-dialog context-usage-dialog" ref={panel} tabIndex={-1}
        role="dialog" aria-modal="true" aria-labelledby="context-heading"
        onKeyDown={(event) => {
          if (event.key !== 'Tab' || event.defaultPrevented) return;
          const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('button:enabled, [role="slider"], [data-step-excerpt]'));
          const index = buttons.findIndex((button) => button === document.activeElement);
          const next = buttons[index + (event.shiftKey ? -1 : 1)];
          if (next) {
            event.preventDefault();
            next.focus();
          }
        }}>
        <header>
          <h3 id="context-heading">{inspect ? 'Context history' : 'Context and usage'}</h3>
          <button type="button" ref={close} className="icon-button" onClick={onClose} aria-label="Close usage details">
            <X size={16} aria-hidden="true" />
          </button>
        </header>
        {inspect ? (
          <ContextHistoryView entries={entries} turns={turns} onJump={onJump} onOverview={() => setInspect(false)} />
        ) : (
          <>
            <p className="context-model mono">{details.active}</p>
            <div className="context-reading">
              <Ring details={details} />
              <strong>{reading(details)}</strong>
            </div>
            {used !== null && limit > 0 && (
              <div className="context-capacity">
                <progress aria-label="Last measured context" max={limit} value={Math.min(used, limit)} />
                <span className="tabular">{count(used)} of {count(limit)} tokens at the last model step
                  {used <= limit && ' · ' + count(limit - used) + ' left'}</span>
              </div>
            )}
            {changed && last.status === 'measured' && (
              <p>Last reading on {details.previousLabel || 'a previous model'} used {last.uncertain && 'at least '}{count(last.used)} tokens.</p>
            )}
            {details.limits && <p>
              {limit > 0 && 'Input and output share the ' + count(limit) + '-token context. '}
              Input limit {count(details.limits.input)} tokens
              {details.limits.output && ' · Output limit ' + count(details.limits.output) + ' tokens'}.
            </p>}
            {showAuto && (
              <p>Automatic compaction starts at {count(trigger)} tokens
                {policy?.working_window && policy.working_window < limit
                  ? ' in a ' + count(policy.working_window) + '-token working window' : ''}.</p>
            )}
            {limit > 0 && trigger === null && <p>Automatic compaction is off.</p>}
            {estimate?.model === details.active && !changed && <ContextEstimate values={estimate.values} latest />}
            <dl className="context-totals tabular">
              <div><dt>{tokens.partial ? 'Recorded tokens' : 'Session tokens'}</dt><dd>{tokens.value(details.total)}</dd></div>
              <div><dt>{tokens.partial ? 'Recorded input' : 'Input including cache'}</dt><dd>{tokens.value(details.input)}</dd></div>
              <div><dt>Output</dt><dd>{tokens.value(details.output)}</dd></div>
              <div><dt>Cache reads</dt><dd>{tokens.value(details.read)}</dd></div>
              <div><dt>Cache writes</dt><dd>{tokens.value(details.written)}</dd></div>
              <div><dt>{price.label}</dt><dd>{price.value}</dd></div>
            </dl>
            {tokens.note && <p>{tokens.note}</p>}
            {price.note && <p>{price.note}</p>}
            {details.price.status === 'empty' ? <p>No model usage yet.</p> : (
              <p>Totals use the available reports for this chat. {details.price.bounded &&
                'Step history shows only the latest ' + count(entries.length) + ' entries. '}
                Providers may bill tools and other services separately.</p>
            )}
            {onWorkspace && <button type="button" className="button" onClick={onWorkspace}>Workspace usage</button>}
            {entries.length > 0 && <button type="button" ref={history} className="button"
              onClick={() => setInspect(true)}>Step history</button>}
            {onCompact && <footer>
              <span>Summarizing earlier messages uses a model request.</span>
              <button className="button" type="button" onClick={onCompact}>Compact now</button>
            </footer>}
          </>
        )}
      </div>
    </div>
  );
}
