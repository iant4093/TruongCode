import type { AgentEvent, ContextEstimate, MessageDto, TokenUsage } from '../contract';
import type { ContextEntry } from './contextHistory';

const extraLabels = {
  reasoning: 'Reasoning',
  shell_results: 'Shell output',
  web_results: 'Web results',
  skill_results: 'Skills',
  resource_results: 'MCP resources',
};

export const inputLabels = {
  instructions: 'Instructions',
  tool_definitions: 'Tool definitions',
  conversation: 'Conversation',
  tool_inputs: 'Tool arguments',
  file_results: 'File results',
  worker_results: 'Worker results',
  ...extraLabels,
  tool_results: 'Other tool results',
  media: 'Media',
  summaries: 'Summaries',
} satisfies Record<keyof ContextEstimate, string>;

export const inputCategories = Object.keys(inputLabels) as (keyof ContextEstimate)[];

type EstimateEvent = Extract<AgentEvent, { type: 'context_estimated' }>;
type Step = Extract<AgentEvent, { type: 'step_finished' }>;

export interface PendingEstimate {
  event: EstimateEvent;
  workspace: string;
  created: number;
  turn: string | null;
}

/** The measured fields identify this exact persisted step across the
 * post-turn refresh. Never carry a full event, message, path or prompt. */
export interface EstimatedInput {
  values: ContextEstimate;
  message: string;
  model: string;
  usage: TokenUsage;
  cost: number;
}

function uuid(id: unknown) {
  return typeof id === 'string' && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id) &&
    id !== '00000000-0000-0000-0000-000000000000';
}

function count(value: number) {
  return Number.isSafeInteger(value) && value >= 0;
}

/** Validate the entire shape before even the short-lived first-send buffer.
 * Only count values and the two joining IDs cross this boundary. */
export function checkedEstimate(event: EstimateEvent): EstimateEvent | null {
  if (Object.keys(event).length !== 4 || event.type !== 'context_estimated' ||
      !['session_id', 'message_id', 'estimate', 'type'].every((key) => Object.hasOwn(event, key)) ||
      !uuid(event.session_id) || !uuid(event.message_id)) return null;
  const raw = event.estimate;
  if (!raw || typeof raw !== 'object' || Array.isArray(raw) || Object.keys(raw).some((key) => !Object.hasOwn(inputLabels, key))) {
    return null;
  }
  const values = {} as ContextEstimate;
  let total = 0;
  for (const key of inputCategories) {
    if (!Object.hasOwn(raw, key)) {
      if (Object.hasOwn(extraLabels, key)) continue;
      return null;
    }
    const value = raw[key];
    if (typeof value !== 'number' || !count(value)) return null;
    values[key] = value;
    total += value;
  }
  if (!Number.isSafeInteger(total)) return null;
  return { type: 'context_estimated', session_id: event.session_id, message_id: event.message_id, estimate: values };
}

export function matchedEstimate(pending: PendingEstimate, step: Step): EstimatedInput | undefined {
  const { event } = pending;
  if (event.message_id !== step.message_id || event.session_id !== step.session_id ||
      !count(step.step) || !step.step || typeof step.model_id !== 'string' ||
      !/^[A-Za-z0-9._:+@/-]{1,160}$/u.test(step.model_id) ||
      !Number.isFinite(step.cost_usd) || step.cost_usd < 0) return undefined;
  const { input_tokens, output_tokens, cache_read_tokens, cache_write_tokens } = step.usage;
  if (![input_tokens, output_tokens, cache_read_tokens, cache_write_tokens].every(count)) return undefined;
  return {
    message: step.message_id, model: step.model_id, values: event.estimate,
    usage: { input_tokens, output_tokens, cache_read_tokens, cache_write_tokens },
    cost: step.cost_usd,
  };
}

/** A normal post-turn bootstrap replaces the visible history. Reuse only
 * live estimates corroborated by one unambiguous assistant step. */
export function confirmedEstimates(previous: readonly ContextEntry[], messages: readonly MessageDto[]) {
  const candidates = new Map<string, EstimatedInput | null>();
  for (const { estimate } of previous) {
    if (estimate) candidates.set(estimate.message, candidates.has(estimate.message) ? null : estimate);
  }
  const confirmed = new Map<string, EstimatedInput>();
  if (!candidates.size) return confirmed;
  for (const message of messages) {
    const item = candidates.get(message.id);
    if (!item) {
      if (item === null) confirmed.delete(message.id);
      continue;
    }
    candidates.set(message.id, null);
    if (message.role !== 'assistant') continue;
    const parts = message.parts.filter((part) => part.type === 'step_meta');
    const report = parts[0];
    if (parts.length === 1 && report.model_id === item.model && report.cost_usd === item.cost &&
        report.input_tokens === item.usage.input_tokens && report.output_tokens === item.usage.output_tokens &&
        report.cache_read_tokens === item.usage.cache_read_tokens &&
        report.cache_write_tokens === item.usage.cache_write_tokens) confirmed.set(item.message, item);
  }
  return confirmed;
}
