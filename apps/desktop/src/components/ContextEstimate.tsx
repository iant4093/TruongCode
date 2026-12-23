import { useId, useLayoutEffect, useRef, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import type { ContextEstimate as Counts } from '../contract';
import { inputCategories, inputLabels } from '../lib/contextEstimate';

const count = new Intl.NumberFormat('en-US');

// Each row is a share of the whole estimated input, independent of the
// provider's reported context, quota, cache model and cost.
export function ContextEstimate({ values, latest = false }: { values: Counts; latest?: boolean }) {
  const [expanded, setExpanded] = useState(false);
  const group = useRef<HTMLDivElement>(null);
  const id = useId();
  const rows = inputCategories.map((key) => ({ key, tokens: values[key] ?? 0 }))
    .filter((row) => row.tokens > 0).sort((a, b) => b.tokens - a.tokens);
  const total = rows.reduce((sum, row) => sum + row.tokens, 0);
  useLayoutEffect(() => {
    if (expanded) group.current?.scrollIntoView?.({ block: 'nearest' });
  }, [expanded]);
  useLayoutEffect(() => {
    const node = group.current;
    return () => {
      // A compaction or a step without estimates can remove this focused
      // control while the user is still inspecting the live dialog.
      if (!node?.isConnected || !node.contains(document.activeElement)) return;
      const dialog = node.closest('[role="dialog"]');
      const anchor = dialog?.querySelector<HTMLElement>('[role="slider"]') ??
        dialog?.querySelector<HTMLElement>('header button');
      anchor?.focus();
    };
  }, []);
  return (
    <div className="context-estimate tabular" ref={group}>
      <button type="button" tabIndex={0} aria-expanded={expanded} aria-controls={id}
        onClick={() => setExpanded(!expanded)}>
        <span>Estimated input</span>
        <strong>{count.format(total)} {total === 1 ? 'token' : 'tokens'}</strong>
        <ChevronDown size={14} aria-hidden="true" />
      </button>
      <div id={id} hidden={!expanded}>
        <p>Local estimate for {latest ? 'the last request' : 'this request'}. Provider usage and costs are separate.</p>
        {rows.length > 0 && <dl>
          {rows.map(({ key, tokens }) => (
            <div key={key}>
              <dt>{inputLabels[key]}</dt>
              <dd>{count.format(tokens)}</dd>
              <dd aria-hidden="true"><i style={{ width: (100 * tokens / total) + '%' }} /></dd>
            </div>
          ))}
        </dl>}
      </div>
    </div>
  );
}
