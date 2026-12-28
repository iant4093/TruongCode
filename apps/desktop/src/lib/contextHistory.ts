import type { ModelDto, TokenUsage } from '../contract';
import type { EstimatedInput } from './contextEstimate';
import type { TurnView } from './ledger';
import { modelLimits, type ModelLimits } from './modelLimits';

// Retain only numeric telemetry and bounded identities. A model response,
// tool payload or summary must never be duplicated into the history.
export const CONTEXT_HISTORY_LIMIT = 96;
export const CONTEXT_VISIBLE_STEPS = 24;

export type ContextReading = {
  kind: 'step';
  message: string | null;
  model: string | null;
  limit: number | null;
  limits?: ModelLimits;
  used: number;
  input: number;
  output: number;
  read: number;
  written: number;
  cache: 'separate' | 'included' | 'unspecified';
  cost: number | null;
} | { kind: 'compacted' } | { kind: 'unreported'; cost?: number | null };

export type ContextEntry = ContextReading & { order: number; estimate?: EstimatedInput };

export function appendContext(
  entries: readonly ContextEntry[], reading: ContextReading, estimate?: EstimatedInput,
): ContextEntry[] {
  const order = (entries.at(-1)?.order ?? 0) + 1;
  return [...entries.slice(1 - CONTEXT_HISTORY_LIMIT), { ...reading, order, ...(estimate && { estimate }) }];
}

export function contextReading(
  usage: TokenUsage, used: number, model?: ModelDto, message?: string, cost?: number,
): ContextReading {
  const { input_tokens: input, output_tokens: output, cache_read_tokens: read, cache_write_tokens: written } = usage;
  const amount = cost !== undefined && Number.isFinite(cost) && cost >= 0 ? cost : null;
  if (used <= 0 || ![input, output, read, written, used].every((n) => Number.isSafeInteger(n) && n >= 0)) {
    // The provider may omit token counts while reporting a price.
    return { kind: 'unreported', ...(cost !== undefined && { cost: amount }) };
  }
  const limit = model?.context_window;
  const limits = modelLimits(model);
  return {
    kind: 'step', used, input, output, read, written,
    limit: limit && Number.isSafeInteger(limit) && limit > 0 ? limit : null,
    ...(limits && { limits }),
    message: typeof message === 'string' && /^[A-Za-z0-9._:-]{1,96}$/u.test(message) ? message : null,
    model: model && /^[A-Za-z0-9._:+@/-]{1,160}$/u.test(model.id) ? model.id : null,
    cache: input === 0 || model?.cache_in_input === false ? 'separate'
      : model?.cache_in_input === true ? 'included' : 'unspecified',
    cost: amount,
  };
}

// Resolve through a visible response or owned tool only. A step with no
// display evidence (or one copied into two turns) has no reliable jump.
export function contextTurn(step: ContextEntry, turns: readonly TurnView[]): { id: string; number: number } | null {
  if (step.kind !== 'step' || !step.message) return null;
  let found: { id: string; number: number } | null = null;
  let number = 0;
  for (const turn of turns) {
    if (turn.request && !turn.steerPending) number += 1;
    if (!turn.blocks.some((block) => block.kind !== 'compaction' && block.messageId === step.message) &&
        !turn.tools.some((tool) => tool.messageId === step.message)) continue;
    if (found || !turn.request || turn.steerPending) return null;
    found = { id: turn.id, number };
  }
  if (found && turns.filter((turn) => turn.id === found?.id).length !== 1) return null;
  return found;
}

export function contextIndex(key: string, index: number, length: number): number | null {
  switch (key) {
    case 'ArrowLeft': case 'ArrowDown': return Math.max(0, index - 1);
    case 'ArrowRight': case 'ArrowUp': return Math.min(length - 1, index + 1);
    case 'PageDown': return Math.max(0, index - CONTEXT_VISIBLE_STEPS);
    case 'PageUp': return Math.min(length - 1, index + CONTEXT_VISIBLE_STEPS);
    case 'Home': return 0;
    case 'End': return length - 1;
    default: return null;
  }
}
