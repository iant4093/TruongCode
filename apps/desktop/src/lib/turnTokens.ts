import type { ModelDto, TokenUsage } from '../contract';
import { CONTEXT_VISIBLE_STEPS } from './contextHistory';
import type { TurnFeedItem, TurnView } from './ledger';

export type TurnTokenMode = 'off' | 'summary' | 'detailed';
export interface StepTokens {
  input: number | null;
  output: number;
  cached: number | null;
}
type RecordedStep = StepTokens & { source: number };
export interface TurnTokenReport extends StepTokens {
  count: number;
  partial: boolean;
  steps: readonly RecordedStep[];
}

// Only a unique catalog match can establish whether an input count already
// includes cache reads and writes. Never guess from a model or provider name.
export function cachePolicies(models: readonly ModelDto[]) {
  const result = new Map<string, boolean | undefined>();
  for (const { id, cache_in_input } of models) {
    result.set(id, !result.has(id) && id && typeof cache_in_input === 'boolean' ? cache_in_input : undefined);
  }
  return result;
}

const empty: TurnTokenReport = { input: 0, output: 0, cached: 0, count: 0, partial: false, steps: [] };

function missing(previous: TurnTokenReport) {
  return previous.partial ? previous : { ...previous, partial: true };
}

function add(previous: TurnTokenReport, step: RecordedStep): TurnTokenReport {
  const input = previous.input === null || step.input === null ? null : previous.input + step.input;
  const output = previous.output + step.output;
  const cached = previous.cached === null || step.cached === null ? null : previous.cached + step.cached;
  if (!Number.isSafeInteger((input ?? 0) + output) || !Number.isSafeInteger(cached ?? 0)) return missing(previous);
  return {
    count: previous.count + 1, partial: previous.partial, input, output, cached,
    steps: [...previous.steps.slice(1 - CONTEXT_VISIBLE_STEPS), step],
  };
}

/** Only a row belonging to the displayed prompt can anchor a reading. An
 * orphaned step cannot inherit the text or tools from the preceding step. */
export function stepSource(turn: TurnView, message: string) {
  const block = turn.blocks.at(-1);
  if (block && block.kind !== 'compaction' && block.messageId === message && block.text.trim()) return block.seq;
  const tool = turn.tools.at(-1);
  return tool?.messageId === message ? tool.seq : undefined;
}

/** A display-only projection of the same accepted receipt as the usage meter.
 * Keep a small numeric tail. Never retain arguments, identifiers or model text. */
export function recordTokens(
  previous: TurnTokenReport = empty, usage?: TokenUsage, included?: boolean, source?: number,
): TurnTokenReport {
  if (!usage || source === undefined) return missing(previous);
  const { input_tokens: raw, output_tokens: output, cache_read_tokens: cached, cache_write_tokens: written } = usage;
  const valid = [raw, output, cached, written].every(n => Number.isInteger(n) && n >= 0 && n <= 0xffff_ffff);
  if (!valid || raw + output + cached + written === 0) return missing(previous);

  const cache = cached + written;
  const input = raw === 0 || included === false ? raw + cache
    : !cache || included === true ? raw : null;
  return add(previous, { input, output, cached: input !== null && cache > input ? null : cached, source });
}

/** Collapsed groups retain their own measured counts. Recompute the visible
 * subset if a step is hidden, without exposing the number of hidden rows. */
export function visibleTokens(turn: TurnView, items: readonly TurnFeedItem[]) {
  const report = turn.tokens;
  if (!report?.count) return;
  const shown = new Set<string>();
  for (const item of items) {
    if (item.kind === 'tools') {
      for (const tool of item.tools) if (tool.messageId) shown.add(tool.messageId);
    } else if (item.block.kind !== 'compaction') shown.add(item.block.messageId);
  }
  if (!shown.size) return;
  const visible = new Set<number>();
  let hidden = false;
  for (const block of turn.blocks) {
    if (block.kind === 'compaction') continue;
    if (shown.has(block.messageId)) visible.add(block.seq);
    else hidden = true;
  }
  for (const tool of turn.tools) {
    if (!tool.messageId) continue;
    if (shown.has(tool.messageId)) visible.add(tool.seq);
    else hidden = true;
  }
  const steps = report.steps.filter(step => visible.has(step.source));
  if (!steps.length) return;
  if (!hidden && steps.length === report.steps.length) return report;
  return steps.length === report.count ? report : steps.reduce(add, missing(empty));
}

export function cacheHit({ input, cached }: StepTokens) {
  if (!input || cached === null) return '—';
  const share = Math.round(1000 * cached / input);
  if (cached > 0 && share === 0) return '<0.1%';
  if (cached < input && share === 1000) return '>99.9%';
  return (share / 10).toFixed(1) + '%';
}
