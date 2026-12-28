// A context reading describes a single completed model step. A session's
// aggregate token and cost counters keep accumulating across compactions.
import type { ContextPolicy, MessageDto, ModelDto, TokenUsage } from '../contract';
import { appendContext, contextReading, type ContextEntry } from './contextHistory';
import { confirmedEstimates, type EstimatedInput } from './contextEstimate';
import type { TokenTotalsView } from './ledger';
import { modelLimits } from './modelLimits';

type Measurement =
  | { status: 'empty' | 'compacted' | 'unreported' }
  | { status: 'measured'; model: string; used: number };

export interface ContextHistory {
  measurement: Measurement;
  entries: readonly ContextEntry[];
  // A newly loaded snapshot may already include a queued StepFinished event.
  restored?: ReadonlySet<string>;
  recent?: { message: string; step: number };
  // Only the cache tokens that the provider excluded from input_tokens.
  additionalInput: number;
  // Fixed counters for all observed reports. The chart itself retains only
  // a short tail, so its visible entries cannot establish price coverage.
  prices: { priced: number; unpriced: number; missing: number; invalid: boolean };
  policy?: ContextPolicy;
}

export function emptyContext(policy?: ContextPolicy): ContextHistory {
  return {
    measurement: { status: 'empty' }, entries: [], additionalInput: 0,
    prices: { priced: 0, unpriced: 0, missing: 0, invalid: false }, policy,
  };
}

export function afterCompaction(history: ContextHistory): ContextHistory {
  return {
    ...history, measurement: { status: 'compacted' },
    entries: appendContext(history.entries, { kind: 'compacted' }),
  };
}

function tokens(value: number): number {
  return Number.isSafeInteger(value) && value > 0 ? value : 0;
}

/** Mirror core context_tokens. An OpenAI-compatible nonzero input total
 * includes cache hits, even if an upstream breakdown exceeds that total. */
function account(
  history: ContextHistory, model: string, usage: TokenUsage, route?: ModelDto,
  message?: string, cost?: number, ambiguous = false, estimate?: EstimatedInput,
): ContextHistory {
  const input = tokens(usage.input_tokens);
  const cached = tokens(usage.cache_read_tokens) + tokens(usage.cache_write_tokens);
  const disjoint = route?.cache_in_input === false || input === 0;
  const extra = disjoint ? cached : 0;
  const used = input + extra + tokens(usage.output_tokens);
  const reading = contextReading(usage, used, ambiguous ? undefined : route, message, cost);
  const prices = { ...history.prices };
  if (cost === undefined) prices.missing++;
  else if (!Number.isFinite(cost) || cost < 0) prices.invalid = true;
  else if (cost === 0) prices.unpriced++;
  else prices.priced++;
  return {
    ...history, prices,
    additionalInput: history.additionalInput + extra,
    entries: appendContext(history.entries, reading, estimate),
    measurement: reading.kind === 'step' && model
      ? { status: 'measured', model, used }
      : { status: 'unreported' },
  };
}

// Live and restored readings have the same public shape. appendContext
// keeps the exact entry objects until eviction. Tie a number to the entry
// only, never a separate list of live message IDs or event payloads.
const liveSteps = new WeakMap<ContextEntry, number>();

export function reportedStep(history: ContextHistory, message: string, step: number) {
  if (history.restored?.has(message) ||
      (history.recent?.message === message && history.recent.step === step)) return true;
  return typeof message === 'string' && Number.isSafeInteger(step) && history.entries.some(entry =>
    (entry.kind === 'step' ? entry.message : entry.estimate?.message) === message && liveSteps.get(entry) === step);
}

export function measureStep(
  history: ContextHistory, model: string, usage: TokenUsage, models: readonly ModelDto[],
  message?: string, cost?: number, estimate?: EstimatedInput, step?: number,
): ContextHistory {
  const routes = models.filter((entry) => entry.id === model);
  const next = account(history, model, usage, routes[0], message, cost, routes.length > 1, estimate);
  const entry = next.entries.at(-1);
  if (entry && step !== undefined && Number.isSafeInteger(step)) liveSteps.set(entry, step);
  return next;
}

export function restoreContext(
  session: string | null, messages: readonly MessageDto[], models: readonly ModelDto[], policy?: ContextPolicy,
  live?: readonly ContextEntry[],
): ContextHistory {
  if (!session) return emptyContext();
  const confirmed = live && confirmedEstimates(live, messages);
  const routes = new Map<string, ModelDto>();
  const ambiguous = new Set<string>();
  for (const model of models) {
    if (routes.has(model.id)) ambiguous.add(model.id);
    routes.set(model.id, model);
  }
  let history = emptyContext(policy);
  const restored = new Set<string>();
  // An older saved response can appear first as plain text and later
  // with metadata. Count an absent receipt only once, after replay.
  const missing = new Set<string>();
  for (const message of messages) {
    if (message.session_id !== session || (message.role !== 'assistant' && message.role !== 'user')) continue;
    if (message.parts.some((part) => part.type === 'compaction')) {
      history = afterCompaction(history);
      continue;
    }
    if (message.role !== 'assistant' || restored.has(message.id)) continue;
    const report = message.parts.find((part) => part.type === 'step_meta');
    if (report) {
      missing.delete(message.id);
      restored.add(message.id);
      history = account(history, report.model_id, report, routes.get(report.model_id),
        message.id, report.cost_usd, ambiguous.has(report.model_id), confirmed?.get(message.id));
    } else if (!missing.has(message.id)) {
      missing.add(message.id);
      history = {
        ...history, measurement: { status: 'unreported' },
        entries: appendContext(history.entries, { kind: 'unreported' }),
      };
    }
  }
  if (missing.size) history = {
    ...history, prices: { ...history.prices, missing: history.prices.missing + missing.size },
  };
  return restored.size ? { ...history, restored } : history;
}

function priceStatus(history: ContextHistory, cost: number, hasTokens: boolean) {
  const { priced, unpriced, missing, invalid } = history.prices;
  if (invalid || !Number.isFinite(cost) || cost < 0 || (cost === 0 && priced > 0)) return 'unavailable';
  if (cost > 0) return unpriced || missing || !priced ? 'partial' : 'reported';
  if (unpriced) return 'unpriced';
  return hasTokens || missing || history.entries.length ? 'unavailable' : 'empty';
}

export function contextDetails(
  history: ContextHistory, totals: TokenTotalsView, active: string, models: readonly ModelDto[],
) {
  const label = (id: string) => /^[A-Za-z0-9._:+@/-]{1,160}$/u.test(id) ? id : null;
  const selectedIndex = models.findIndex((model) => model.id === active);
  const selected = models[selectedIndex];
  const limit = tokens(selected?.context_window ?? 0);
  const limits = selected?.max_input !== undefined && !models.some((model, i) => i !== selectedIndex && model.id === active)
    ? modelLimits(selected) : undefined;
  const last = history.measurement;
  const changed = last.status === 'measured' && last.model !== active;
  const previousLabel = last.status === 'measured' && models.some((entry) => entry.id === last.model)
    ? label(last.model) : null;
  const used = selected && last.status === 'measured' && !changed ? last.used : null;
  const policy = selected && history.policy?.model_id === active ? history.policy : undefined;
  const input = tokens(totals.inputTokens) + history.additionalInput;
  const output = tokens(totals.outputTokens);
  const fraction = used !== null && limit > 0 ? Math.min(1, used / limit) : null;
  return {
    active: (selected && label(active)) || 'Current model', previousLabel,
    limit, used, fraction, changed, last, policy,
    ...(limits && { limits }),
    input, output, total: input + output,
    read: tokens(totals.cacheReadTokens), written: tokens(totals.cacheWriteTokens),
    cost: Number.isFinite(totals.costUsd) ? Math.max(0, totals.costUsd) : 0,
    price: {
      ...history.prices,
      status: priceStatus(history, totals.costUsd,
        !!(input || output || totals.cacheReadTokens || totals.cacheWriteTokens)),
      bounded: (history.entries[0]?.order ?? 1) > 1,
    },
  };
}

export type UsageDetails = ReturnType<typeof contextDetails>;
