import type { ModelDto } from '../contract';

type Declaration = Pick<ModelDto, 'context_window' | 'max_input'> & { max_output?: number };

export interface ModelLimits {
  input: number;
  output?: number;
}

export function validCapacity(tokens: unknown): tokens is number {
  return typeof tokens === 'number' && Number.isInteger(tokens) && tokens > 0 && tokens <= 0xffff_ffff;
}

/** A shared window and a reply ceiling don't imply a prompt ceiling. Only
 * show the latter for a route declaring it. Zero context means unknown. */
export function modelLimits(model?: Declaration): ModelLimits | undefined {
  if (!model) return;
  const { context_window: total, max_input: input, max_output: output } = model;
  if (!validCapacity(input) || (total !== 0 && (!validCapacity(total) || input > total))) return;
  return { input, ...(validCapacity(output) && (!total || output <= total) && { output }) };
}

const exact = new Intl.NumberFormat('en-US');

export function inputHint(input: number): string {
  return 'Input limit ' + exact.format(input) + ' tokens';
}

/** Avoid rounding an input ceiling up to a value the route cannot accept. */
export function compactInput(input: number): string {
  const amount = input % 1_000_000 === 0 ? input / 1_000_000 + 'M'
    : input % 1_000 === 0 ? input / 1_000 + 'k' : exact.format(input);
  return amount + ' input';
}
