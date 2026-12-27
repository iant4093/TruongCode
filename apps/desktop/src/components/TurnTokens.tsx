import { useId, useLayoutEffect, useRef, useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { cacheHit, type StepTokens, type TurnTokenReport } from '../lib/turnTokens';

const count = new Intl.NumberFormat('en-US');
const format = (value: number | null) => value === null ? '—' : count.format(value);
const total = ({ input, output }: StepTokens) => input === null ? null : input + output;

/** Only measured steps count. The sum covers all reports, even when the
 * bounded list below the summary shows just the latest steps. */
export function TurnTokens({ report, detailed, onResize }: {
  report: TurnTokenReport;
  detailed: boolean;
  onResize?: () => void;
}) {
  const panelId = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const changed = useRef(false);
  const [open, setOpen] = useState(detailed);
  useLayoutEffect(() => {
    if (changed.current) {
      const anchor = open ? trigger.current?.parentElement : trigger.current;
      anchor?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
      onResize?.();
    }
    changed.current = false;
  }, [open, onResize]);
  function toggle() {
    changed.current = true;
    setOpen(value => !value);
  }
  const first = report.count - report.steps.length;
  return <div className="turn-tokens tabular" data-quote-ignore="true" onKeyDown={event => {
    if (event.nativeEvent.isComposing || event.keyCode === 229 || event.repeat) {
      if (event.key === 'Enter' || event.key === ' ') event.preventDefault();
      return;
    }
    if (event.key !== 'Escape' || !open || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
    event.preventDefault();
    event.stopPropagation();
    trigger.current?.focus({ preventScroll: true });
    toggle();
  }}>
    <button type="button" className="turn-tokens-toggle" aria-expanded={open} ref={trigger}
      aria-controls={open ? panelId : undefined} onClick={toggle}>
      <ChevronRight size={13} aria-hidden="true" />
      <span>Tokens · {format(report.count)} recorded {report.count === 1 ? 'step' : 'steps'}</span>
      <span>{format(report.input)} input</span>
      <span>{format(report.output)} output</span>
      <span>{format(report.cached)} cached</span>
      <span>{cacheHit(report)} hit</span>
      <span>{format(total(report))} total</span>
      {report.partial && <span>Partial</span>}
    </button>
    {open && <div id={panelId} className="turn-tokens-detail">
      <div role="region" aria-label="Turn token breakdown" tabIndex={0}
        onFocus={event => event.currentTarget.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })}>
        <table aria-label="Reported tokens by model step">
          <thead><tr>{['Step', 'Input', 'Output', 'Cached', 'Hit', 'Total'].map(label =>
            <th scope="col" key={label}>{label}</th>)}</tr></thead>
          <tbody>{report.steps.map((step, index) => <tr key={first + index}>
            <th scope="row">{format(first + index + 1)}</th>
            <td>{format(step.input)}</td>
            <td>{format(step.output)}</td>
            <td>{format(step.cached)}</td>
            <td>{cacheHit(step)}</td>
            <td>{format(total(step))}</td>
          </tr>)}</tbody>
        </table>
      </div>
      <p>{first > 0 && 'Showing the last ' + format(report.steps.length) + ' recorded steps. '}
        {report.partial && 'Only visible steps with reported counts are included. '}
        Input includes cache reads and writes. Hit is the share of input read from cache.
        {' '}A dash means unavailable.</p>
    </div>}
  </div>;
}
