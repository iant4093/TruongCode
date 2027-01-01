import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowLeft, ChevronLeft, ChevronRight } from 'lucide-react';
import { type StepRow, type StepTarget, visibleStep } from '../lib/contextStep';
import type { ContextEntry } from '../lib/contextHistory';
import type { TurnView } from '../lib/ledger';

interface Props {
  target: StepTarget;
  entries: readonly ContextEntry[];
  turns: readonly TurnView[];
  onBack: () => void;
  onJump: (entry: ContextEntry, turn: string) => void;
}

const groups = ['All', 'Prompt', 'Reply', 'Tools', 'Issues'] as const;
type Group = typeof groups[number];

function inGroup(group: Group, row: StepRow) {
  return group === 'All' || (group === 'Issues' ? row.issue : group === row.group);
}

export function StepInspector({ target, entries, turns, onBack, onJump }: Props) {
  const [filter, setFilter] = useState<Group>('All');
  const [position, setPosition] = useState(0);
  const back = useRef<HTMLButtonElement>(null);
  const [expired, expire] = useState(false);
  const step = useMemo(() => expired ? null : visibleStep(target, entries, turns), [expired, target, entries, turns]);
  const rows = step?.rows.filter(row => inGroup(filter, row)) ?? [];
  const index = Math.min(position, rows.length - 1);
  const row = rows[index];
  const available = !!step;
  useLayoutEffect(() => {
    if (!available) expire(true);
    const panel = back.current?.closest<HTMLElement>('.context-usage-dialog');
    if (panel) panel.scrollTop = 0;
    if (!document.hidden && (available || document.activeElement === document.body)) {
      back.current?.focus({ preventScroll: true });
    }
  }, [available]);

  return <section className="step-inspector" aria-label="Visible step details">
    <div className="step-inspector-heading">
      <button className="button" type="button" ref={back} onClick={onBack}>
        <ArrowLeft size={14} aria-hidden="true" />Back to chart
      </button>
      <span className="tabular">Entry {target.entry.order}</span>
    </div>
    {!step ? <p role="alert">This step is no longer available. Choose a reading from the chart.</p> : <>
      <p>Prompt for this turn, plus the reply and tools from this step.</p>
      <div className="step-filters" role="group" aria-label="Filter step details">
        {groups.map(group => {
          const total = step.rows.filter(item => inGroup(group, item)).length;
          if (!total && group !== filter) return null;
          return <button key={group} type="button" className={group === filter ? 'button button-primary' : 'button'}
            aria-pressed={group === filter}
            onClick={() => { setFilter(group); setPosition(0); }}>
            {group}<span className="tabular">{total}</span>
          </button>;
        })}
      </div>
      {row ? <>
        <div className="step-inspector-heading">
          <button type="button" className="icon-button" aria-label="Previous item" aria-disabled={index === 0}
            onClick={() => { if (index > 0) setPosition(index - 1); }}>
            <ChevronLeft size={16} aria-hidden="true" />
          </button>
          <span role="status" className="tabular">{index + 1} of {rows.length} · {row.label}</span>
          <button type="button" className="icon-button" aria-label="Next item" aria-disabled={index + 1 >= rows.length}
            onClick={() => { if (index + 1 < rows.length) setPosition(index + 1); }}>
            <ChevronRight size={16} aria-hidden="true" />
          </button>
        </div>
        <pre key={filter + index} data-step-excerpt="" tabIndex={0} aria-label={row.label}
          className={row.issue ? 'step-issue' : undefined} dir="auto">{row.text || (row.clipped ? 'Preview limit reached' : 'No text')}</pre>
        {row.clipped && <p>Preview shortened. Jump to the message for more.</p>}
      </> : <p role="status">No items match this filter.</p>}
      {step.omitted > 0 && <p>{step.omitted} more items in the conversation.</p>}
      <button className="button" type="button" onClick={() => onJump(target.entry, target.turn)}>
        Jump to message {step.number}
      </button>
    </>}
  </section>;
}
