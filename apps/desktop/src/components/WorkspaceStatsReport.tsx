import { useLayoutEffect, useRef, useState } from 'react';
import { RefreshCw } from 'lucide-react';
import {
  closeWorkspaceStats, openWorkspaceStats, readWorkspaceStats,
  type WorkspacePeriod, type WorkspaceStats, type WorkspaceStatsTarget, type WorkspaceToolOutcomes,
} from '../contract';
import { checkedStats, replyBuckets, requests, statsPeriods, validStatsId } from '../lib/workspaceStats';

const exact = new Intl.NumberFormat('en-US');
const cost = new Intl.NumberFormat('en-US', {
  style: 'currency', currency: 'USD', minimumFractionDigits: 2, maximumFractionDigits: 5,
});
const utc = new Intl.DateTimeFormat('en-US', { month: 'short', day: 'numeric', year: 'numeric', timeZone: 'UTC' });
const date = (day: number) => utc.format(new Date(day * 86_400_000));

function estimate(value: number, incomplete: boolean) {
  if (value === 0 && incomplete) return 'Unreported';
  if (value > 0 && value < 0.00001) return '<$0.00001';
  return cost.format(value);
}

function Coverage({ report }: { report: WorkspaceStats }) {
  const c = report.coverage;
  if (!c || !(c.missing_steps || c.unconfirmed_costs || c.missing_tokens)) return null;
  const number = (n: number, single: string, plural: string) => exact.format(n) + ' ' + (n === 1 ? single : plural);
  return <aside className="workspace-stats-coverage" aria-label="Incomplete usage records">
    <strong>Some usage is missing</strong>
    <ul>
      {c.missing_steps > 0 && <li>{number(c.missing_steps, 'reply', 'replies')} with missing or conflicting usage records.</li>}
      {c.unconfirmed_costs > 0 && <li>{number(c.unconfirmed_costs, 'request', 'requests')} without a confirmed price.</li>}
      {c.missing_tokens > 0 && <li>{number(c.missing_tokens, 'request', 'requests')} without token counts.</li>}
    </ul>
  </aside>;
}

function Activity({ report }: { report: WorkspaceStats }) {
  const buckets = replyBuckets(report);
  const max = Math.max(1, ...buckets.map((bucket) => bucket.replies));
  const [index, select] = useState(buckets.length - 1);
  const selected = buckets[index];
  const days = date(selected.start) + (selected.start < selected.end ? ' – ' + date(selected.end) : '');
  const label = days + ' · ' + exact.format(selected.replies) + (selected.replies === 1 ? ' reply' : ' replies');
  return <section className="workspace-stats-chart">
    <div>
      <strong>{report.last_day - report.first_day < 31 ? 'Replies by day' : 'Replies by week'}</strong>
      <span>{label}</span>
    </div>
    <div className="workspace-stats-bars" role="slider" tabIndex={0} aria-label="Reply history in UTC"
      aria-valuemin={1} aria-valuemax={buckets.length} aria-valuenow={index + 1} aria-valuetext={label}
      onKeyDown={(event) => {
        switch (event.key) {
          case 'ArrowLeft': case 'ArrowDown': select(Math.max(0, index - 1)); break;
          case 'ArrowRight': case 'ArrowUp': select(Math.min(buckets.length - 1, index + 1)); break;
          case 'Home': select(0); break;
          case 'End': select(buckets.length - 1); break;
          default: return;
        }
        event.preventDefault();
      }}>
      {buckets.map((bucket, i) => (
        <span key={bucket.start} data-active={index === i || undefined} data-empty={!bucket.replies || undefined}
          onPointerEnter={() => select(i)} onClick={() => select(i)}>
          <i style={{ height: (bucket.replies / max) * 100 + '%' }} />
        </span>
      ))}
    </div>
    <div><span>{date(report.first_day)}</span><span>{date(report.last_day)}</span></div>
    {report.history_limited && <p>Chart limited to the latest 366 days. Totals cover all retained history.</p>}
  </section>;
}

function OutcomeCells({ counts, showCancelled }: { counts: WorkspaceToolOutcomes; showCancelled: boolean }) {
  return <>
    <td>{exact.format(counts.succeeded)}</td>
    <td>{exact.format(counts.failed)}</td>
    {showCancelled && <td>{exact.format(counts.cancelled ?? 0)}</td>}
    <td>{exact.format(counts.unfinished)}</td>
  </>;
}

function Tools({ report }: { report: WorkspaceStats }) {
  const { tools, tool_outcomes } = report;
  if (!tools.length) return null;
  if (!tool_outcomes) return <>
    <h4>Tools</h4>
    <dl className="workspace-stats-breakdown">
      {tools.map((item) => <div key={item.name}><dt className="mono">{item.name}</dt><dd>{exact.format(item.calls)}</dd></div>)}
    </dl>
  </>;
  const showCancelled = (tool_outcomes.cancelled ?? 0) > 0;
  return <>
    <table className="workspace-tool-outcomes" data-cancelled={showCancelled || undefined}>
      <caption>Tool outcomes</caption>
      <thead><tr>
        <th scope="col">Tool</th><th scope="col">Calls</th><th scope="col">Succeeded</th>
        <th scope="col">Failed</th>
        {showCancelled && <th scope="col">Cancelled</th>}
        <th scope="col">Unfinished</th>
      </tr></thead>
      <tbody>{tools.map(({ name, calls, outcomes }) => <tr key={name}>
        <th scope="row" className="mono">{name}</th>
        <td>{exact.format(calls)}</td>
        {outcomes && <OutcomeCells showCancelled={showCancelled} counts={outcomes} />}
      </tr>)}</tbody>
      <tfoot><tr>
        <th scope="row">All tools</th>
        <td>{exact.format(report.tool_calls)}</td>
        <OutcomeCells showCancelled={showCancelled} counts={tool_outcomes} />
      </tr></tfoot>
    </table>
    <p>Unfinished means the saved history has no clear result. Later results count toward the date of the call.</p>
  </>;
}

function Totals({ report }: { report: WorkspaceStats }) {
  const { usage, models, coverage } = report;
  if (!report.sessions && !report.subagents && !report.tool_calls && !requests(usage) &&
      !report.assistant_messages && !report.user_messages) {
    return <p role="status" className="workspace-stats-message">No recorded activity for this period.</p>;
  }
  const partialCost = !!(coverage?.missing_steps || coverage?.unconfirmed_costs);
  const partialTokens = !!(coverage?.missing_steps || coverage?.missing_tokens);
  const noCounts = partialTokens && coverage?.missing_tokens === requests(usage);
  const metrics = [
    ['Active days', report.active_days], ['Longest streak', report.longest_streak],
    ['Chats', report.sessions], ['Workers', report.subagents],
    ['User messages', report.user_messages], ['Replies', report.assistant_messages],
    ['Model steps', usage.steps], ['Tool calls', report.tool_calls],
    ['Title requests', usage.titles ?? 0], ['Compactions', usage.compactions ?? 0],
    ['Side questions', usage.asides ?? 0], ['Goal checks', usage.goal_checks ?? 0],
    ['Reported input', usage.input_tokens], ['Output tokens', usage.output_tokens],
    ['Cache reads', usage.cache_read_tokens], ['Cache writes', usage.cache_write_tokens],
  ] as const;
  return <div className="workspace-stats-body tabular" role="region" aria-label="Usage details" tabIndex={0}>
    <dl className="workspace-stats-totals">
      <div><dt>{partialTokens ? 'Recorded tokens' : 'Total tokens'}</dt>
        <dd>{noCounts ? 'Unreported' : exact.format(report.tokens)}</dd></div>
      <div><dt>{partialCost ? 'Recorded cost' : 'Estimated cost'}</dt>
        <dd>{estimate(usage.cost_usd, partialCost)}</dd></div>
    </dl>
    <Coverage report={report} />
    <Activity report={report} />
    <dl className="workspace-stats-breakdown">
      {metrics.map(([key, value]) => <div key={key}><dt>{key}</dt><dd>{exact.format(value)}</dd></div>)}
    </dl>
    {models.length > 0 && <table>
      <caption>Models</caption>
      <thead><tr><th>Model</th><th>Requests</th><th>Tokens</th><th>Estimate</th></tr></thead>
      <tbody>{models.map((item) => <tr key={item.name}>
        <th scope="row" className="mono">{item.name}</th>
        <td>{exact.format(requests(item.usage))}</td>
        <td>{coverage && !item.usage.input_tokens && !item.usage.output_tokens &&
          !item.usage.cache_read_tokens && !item.usage.cache_write_tokens ? 'Unreported' : exact.format(item.tokens)}</td>
        <td>{estimate(item.usage.cost_usd, partialCost)}</td>
      </tr>)}</tbody>
    </table>}
    <Tools report={report} />
    {report.unknown_cache && <p>Totals omit separate cache counts for unrecognized models.</p>}
    <p>Active days and streaks count days with replies. Requests include chat steps, titles, compactions, side questions and goal checks.
      Imported history is included. Known fork copies are excluded.{!coverage && ' Some requests may have no recorded price.'}</p>
  </div>;
}

interface Selection {
  period: WorkspacePeriod;
  revision: number;
}

interface View {
  id?: string;
  opening?: Promise<string>;
}

export function WorkspaceStatsReport({ target, current }: { target: WorkspaceStatsTarget; current: () => boolean }) {
  const view = useRef<View | null>(null);
  const latest = useRef(1);
  const [selection, setSelection] = useState<Selection>({ period: 'year', revision: 1 });
  const [result, setResult] = useState<WorkspaceStats | 'error' | null>(null);

  useLayoutEffect(() => {
    const active: View = {};
    view.current = active;
    return () => {
      view.current = null;
      if (active.id) void closeWorkspaceStats(active.id).catch(() => undefined);
    };
  }, []);

  useLayoutEffect(() => {
    const active = view.current;
    if (!active) return;
    let retired = false;
    const { period, revision } = selection;
    const eligible = () => !retired && current() && view.current === active && latest.current === revision;
    // All range changes share one native display identity. A newer revision
    // interrupts the previous SQLite scan, including a queued reader.
    async function read(scope: View) {
      if (!eligible()) return;
      try {
        scope.opening ??= openWorkspaceStats(target).then((id) => {
          if (!validStatsId(id)) throw new Error();
          if (view.current !== scope || !current()) void closeWorkspaceStats(id).catch(() => undefined);
          else scope.id = id;
          return id;
        });
        const id = await scope.opening;
        if (!eligible()) return;
        const report = await readWorkspaceStats(id, revision, period);
        if (eligible()) setResult(checkedStats(report, id, revision, period));
      } catch {
        if (!eligible()) return;
        if (scope.id) void closeWorkspaceStats(scope.id).catch(() => undefined);
        scope.id = undefined;
        scope.opening = undefined;
        setResult('error');
      }
    }
    queueMicrotask(() => { void read(active); });
    return () => { retired = true; };
  }, [selection]);

  function choose(period: WorkspacePeriod) {
    if (!current()) return;
    setResult(null);
    setSelection({ period, revision: ++latest.current });
  }

  return <>
    <div className="workspace-stats-range">
      <label>Period
        <select className="text-input" value={selection.period}
          onChange={(event) => choose(event.currentTarget.value as WorkspacePeriod)}>
          {statsPeriods.map(([id, name]) => <option key={id} value={id}>{name}</option>)}
        </select>
      </label>
      <span>UTC</span>
      <button className="button button-quiet" type="button"
        onClick={() => choose(selection.period)} aria-label="Refresh workspace usage">
        <RefreshCw size={14} aria-hidden="true" /> Refresh
      </button>
    </div>
    {result === 'error' ? <p className="workspace-stats-message" role="alert">
      Could not verify workspace usage. Refresh to try again.
    </p> : result ? <Totals key={result.revision} report={result} />
      : <p className="workspace-stats-message" role="status">Reading local usage…</p>}
  </>;
}
