import type { RecordedUsage, WorkspacePeriod, WorkspaceStats, WorkspaceToolOutcomes } from '../contract';

export const statsPeriods: readonly [WorkspacePeriod, string][] = [
  ['today', 'Today'], ['seven_days', 'Last 7 days'], ['thirty_days', 'Last 30 days'],
  ['ninety_days', 'Last 90 days'], ['year', 'Year to date'], ['all', 'All time'],
];

export function validStatsId(id: string) {
  return typeof id === 'string' && /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(id);
}

function count(value: number) {
  return Number.isSafeInteger(value) && value >= 0;
}

function checkedUsage(usage: RecordedUsage): RecordedUsage {
  const { steps, titles = 0, compactions = 0, asides = 0, goal_checks = 0, input_tokens, output_tokens,
    cache_read_tokens, cache_write_tokens, cost_usd } = usage;
  if (![steps, titles, compactions, asides, goal_checks, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens].every(count) ||
      !count(steps + titles + compactions + asides + goal_checks) ||
      !Number.isFinite(cost_usd) || cost_usd < 0) throw new Error();
  return { steps, titles, compactions, asides, goal_checks, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, cost_usd };
}

export function requests(usage: RecordedUsage) {
  return usage.steps + (usage.titles ?? 0) + (usage.compactions ?? 0) + (usage.asides ?? 0) + (usage.goal_checks ?? 0);
}

function coverage(raw: WorkspaceStats, usage: RecordedUsage, models: WorkspaceStats['models']) {
  if (!Object.hasOwn(raw, 'coverage')) return {};
  const data = raw.coverage;
  if (!data || typeof data !== 'object' || Array.isArray(data) ||
      !['missing_steps', 'unconfirmed_costs', 'missing_tokens'].every(key => Object.hasOwn(data, key))) throw new Error();
  const { missing_steps, unconfirmed_costs, missing_tokens } = data;
  const total = requests(usage);
  if (![missing_steps, unconfirmed_costs, missing_tokens].every(count) ||
      missing_steps !== raw.assistant_messages - usage.steps ||
      unconfirmed_costs > total || missing_tokens > total) throw new Error();

  // A merged model row can contain both priced and unpriced calls. It
  // gives a lower bound on unknown values, never an exact per-model count.
  let unpriced = 0, priced = 0, unmeasured = 0, measured = 0;
  for (const { usage: row } of models) {
    const n = requests(row);
    if (!n) throw new Error();
    if (row.cost_usd > 0) priced += 1;
    else unpriced += n;
    if (row.input_tokens || row.output_tokens || row.cache_read_tokens || row.cache_write_tokens) measured += 1;
    else unmeasured += n;
  }
  const hasTokens = !!(usage.input_tokens || usage.output_tokens || usage.cache_read_tokens || usage.cache_write_tokens);
  if (models.reduce((sum, row) => sum + requests(row.usage), 0) !== total ||
      unconfirmed_costs < unpriced || unconfirmed_costs > total - priced ||
      missing_tokens < unmeasured || missing_tokens > total - measured ||
      (usage.cost_usd > 0) !== (unconfirmed_costs < total) || hasTokens !== (missing_tokens < total)) throw new Error();
  return { coverage: { missing_steps, unconfirmed_costs, missing_tokens } };
}

function checkedOutcomes(raw: WorkspaceToolOutcomes | undefined, calls: number): WorkspaceToolOutcomes {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw) ||
      !['succeeded', 'failed', 'unfinished'].every((key) => Object.hasOwn(raw, key))) throw new Error();
  const { succeeded, failed, unfinished } = raw;
  const cancelled = Object.hasOwn(raw, 'cancelled') ? raw.cancelled : 0;
  if (cancelled === undefined || ![succeeded, failed, cancelled, unfinished].every(count) ||
      succeeded + failed + cancelled + unfinished !== calls) throw new Error();
  return { succeeded, failed, ...(cancelled ? { cancelled } : {}), unfinished };
}

function label(name: string, other: string) {
  return name === other || (typeof name === 'string' && /^[a-z\d][a-z\d._-]{0,95}$/i.test(name) && !/mcp_/i.test(name));
}

/** The host groups unknown names and strips content. Recheck the envelope
 * and project only known fields. Keep untrusted data out of error messages. */
export function checkedStats(raw: WorkspaceStats, id: string, revision: number, period: WorkspacePeriod): WorkspaceStats {
  if (!raw || raw.id !== id || raw.revision !== revision || raw.period !== period) throw new Error();
  const { first_day, last_day, active_days, longest_streak, sessions, subagents, user_messages, assistant_messages,
    tool_calls, tokens, history_limited, unknown_cache } = raw;
  if (![first_day, last_day, active_days, longest_streak, sessions, subagents, user_messages, assistant_messages,
      tool_calls, tokens].every(count) || first_day > last_day || last_day > 100_000_000 ||
      last_day - first_day >= 366 || active_days < longest_streak || active_days > assistant_messages ||
      typeof history_limited !== 'boolean' || typeof unknown_cache !== 'boolean' ||
      !Array.isArray(raw.activity) || raw.activity.length > 366 || !Array.isArray(raw.models) ||
      raw.models.length > 13 || !Array.isArray(raw.tools) || raw.tools.length > 13) throw new Error();
  let previous = first_day - 1;
  const activity = raw.activity.map((entry): [number, number] => {
    if (!Array.isArray(entry) || entry.length !== 2 || !entry.every(count)) throw new Error();
    const [day, replies] = entry;
    if (day <= previous || day > last_day || replies === 0) throw new Error();
    previous = day;
    return [day, replies];
  });
  const models = raw.models.map(({ name, tokens, usage }) => {
    if (!label(name, 'Other models') || !count(tokens)) throw new Error();
    return { name, tokens, usage: checkedUsage(usage) };
  });
  const totals = Object.hasOwn(raw, 'tool_outcomes') ? checkedOutcomes(raw.tool_outcomes, tool_calls) : null;
  const sums = { succeeded: 0, failed: 0, cancelled: 0, unfinished: 0 };
  const tools = raw.tools.map((row, index) => {
    const { name, calls } = row;
    if (!label(name, 'Other tools') || !count(calls) ||
        (name === 'Other tools' ? index !== raw.tools.length - 1 : index >= 12) ||
        Object.hasOwn(row, 'outcomes') !== (totals !== null)) throw new Error();
    if (!totals) return { name, calls };
    if (calls === 0) throw new Error();
    const outcomes = checkedOutcomes(row.outcomes, calls);
    sums.succeeded += outcomes.succeeded;
    sums.failed += outcomes.failed;
    sums.cancelled += outcomes.cancelled ?? 0;
    sums.unfinished += outcomes.unfinished;
    return { name, calls, outcomes };
  });
  if (totals && (sums.succeeded !== totals.succeeded || sums.failed !== totals.failed ||
      sums.cancelled !== (totals.cancelled ?? 0) || sums.unfinished !== totals.unfinished)) throw new Error();
  if (new Set(models.map((m) => m.name)).size !== models.length ||
      new Set(tools.map((t) => t.name)).size !== tools.length ||
      tools.reduce((sum, row) => sum + row.calls, 0) !== tool_calls ||
      models.reduce((sum, row) => sum + row.tokens, 0) !== tokens ||
      (!history_limited && (activity.length !== active_days ||
        activity.reduce((sum, pair) => sum + pair[1], 0) !== assistant_messages))) throw new Error();
  const usage = checkedUsage(raw.usage);
  return { id, revision, period, first_day, last_day, active_days, longest_streak, sessions, subagents,
    user_messages, assistant_messages, tool_calls, tokens, history_limited, unknown_cache, activity,
    models, tools, ...(totals ? { tool_outcomes: totals } : {}), usage, ...coverage(raw, usage, models) };
}

export function replyBuckets(report: Pick<WorkspaceStats, 'first_day' | 'last_day' | 'activity'>) {
  const { first_day, last_day, activity } = report;
  const size = last_day - first_day < 31 ? 1 : 7;
  const buckets = Array.from({ length: Math.ceil((last_day - first_day + 1) / size) }, (_, i) => {
    const start = first_day + size * i;
    return { start, end: Math.min(start + size - 1, last_day), replies: 0 };
  });
  for (const [day, replies] of activity) buckets[Math.floor((day - first_day) / size)].replies += replies;
  return buckets;
}
