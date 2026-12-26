import type { McpTimeouts } from '../contract';

export const MCP_PHASES = [
  { key: 'startup', label: 'Startup', hint: 'Connect and negotiate.' },
  { key: 'catalog', label: 'Catalog', hint: 'List tools, prompts and resources.' },
  { key: 'execution', label: 'Execution', hint: 'Run tools, expand prompts and read resources.' },
] as const;
export type McpPhase = keyof McpTimeouts;
export type McpTimeoutDraft = Record<McpPhase, string>;

function validMs(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= 43_200_000;
}

/** Read only known, valid values, including when previewing untrusted imports. */
export function readMcpTimeouts(value: unknown): McpTimeouts | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const result: McpTimeouts = {};
  for (const [name, ms] of Object.entries(value)) {
    const phase = MCP_PHASES.find(({ key }) => key === name);
    if (!phase || !validMs(ms)) return null;
    result[phase.key] = ms;
  }
  return result;
}

export function mcpTimeoutSummary(value: unknown): string | null {
  if (value === undefined) return null;
  const parsed = readMcpTimeouts(value);
  if (!parsed) return 'Invalid timeout settings';
  const parts = MCP_PHASES.flatMap(({ key, label }) =>
    parsed[key] === undefined ? [] : [`${label} ${parsed[key]} ms`],
  );
  return parts.length ? parts.join(' · ') : null;
}

export function sameMcpTimeouts(
  left: McpTimeouts | null | undefined, right: McpTimeouts | null | undefined,
): boolean {
  return left === right || (!!left && !!right && MCP_PHASES.every(({ key }) => left[key] === right[key]));
}

export function timeoutDraft(timeout?: McpTimeouts | null): McpTimeoutDraft {
  return {
    startup: String(timeout?.startup ?? ''),
    catalog: String(timeout?.catalog ?? ''),
    execution: String(timeout?.execution ?? ''),
  };
}

/** Use text fields. Native numeric inputs can silently clear invalid text or accept exponents. */
export function timeoutChange(draft: McpTimeoutDraft, original: McpTimeouts) {
  const overrides: McpTimeouts = {};
  const invalid: McpPhase[] = [];
  for (const { key } of MCP_PHASES) {
    if (draft[key] === '') continue;
    const raw = draft[key].trim();
    const ms = Number(raw);
    if (!/^\d+$/.test(raw) || !validMs(ms)) invalid.push(key);
    else overrides[key] = ms;
  }
  const changed = !invalid.length && !sameMcpTimeouts(overrides, original);
  return { invalid, timeout: changed ? overrides : undefined };
}
