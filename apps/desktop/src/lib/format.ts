// Pure display formatting for the TruongCode workbench.
//
// Nothing here holds state or talks to the runtime: the Rust host owns token
// accounting, costs, durations and timestamps. These helpers only shape those
// numbers into compact ledger labels so every surface (rail, header, turn
// card, inspector) formats them the same way.

import { patchArgumentSummary } from './toolPatchSummary';

/** Coerce an unknown rejection / thrown value into a readable message. */
export function describeError(reason: unknown): string {
  if (reason instanceof Error) {
    return reason.message.trim() || reason.name || 'Unexpected error';
  }
  if (typeof reason === 'string') {
    return reason.trim() || 'Unexpected error';
  }
  if (reason === null || reason === undefined) {
    return 'Unexpected error';
  }
  try {
    const encoded = JSON.stringify(reason);
    if (encoded && encoded !== '{}') {
      return encoded;
    }
  } catch {
    // fall through to String()
  }
  return String(reason);
}

function trimZero(value: string): string {
  return value.replace(/\.0+$/, '');
}

/**
 * Compact token count for the telemetry strip: `842`, `1.2k`, `12.3k`,
 * `123k`, `1M`, `2.5M`.
 */
export function formatTokens(count: number): string {
  const value = Number.isFinite(count) ? Math.max(0, count) : 0;
  if (value < 1_000) {
    return String(Math.round(value));
  }
  if (value < 1_000_000) {
    const k = value / 1_000;
    // Round half-up at one decimal for sub-100k values so 6,050 reads 6.1k.
    return `${k >= 100 ? Math.round(k) : trimZero((Math.round(k * 10) / 10).toFixed(1))}k`;
  }
  const m = value / 1_000_000;
  return `${m >= 100 ? Math.round(m) : trimZero(m.toFixed(1))}M`;
}

const catalogDecimal = new Intl.NumberFormat('en-US', { maximumSignificantDigits: 17 });

/** Published USD rate, distinct from an estimated charge. Keep every
 * significant digit of the host number. Use compact scientific notation
 * for extreme values instead of rounding a low rate down to zero. */
export function formatTokenRate(rate: number): string {
  if (!Number.isFinite(rate) || rate < 0) return '—';
  if (rate === 0) return '$0';
  const decimal = catalogDecimal.format(rate);
  return '$' + (decimal.length <= 22 && Number(decimal.replaceAll(',', '')) === rate
    ? decimal : rate.toExponential());
}

/** USD cost, ledger-precise below a dollar and rounded above it. */
export function formatCost(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) {
    return '$0.00';
  }
  if (usd < 0.0001) {
    return '<$0.0001';
  }
  if (usd < 1) {
    return `$${usd.toFixed(4)}`;
  }
  return `$${usd.toFixed(2)}`;
}

/** Human duration: `12ms`, `1.2s`, `1m 5s`. */
export function formatDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms) || ms < 0) {
    return '—';
  }
  if (ms < 1_000) {
    return `${Math.round(ms)}ms`;
  }
  if (ms < 60_000) {
    return `${trimZero((ms / 1_000).toFixed(1))}s`;
  }
  const minutes = Math.floor(ms / 60_000);
  const seconds = Math.round((ms % 60_000) / 1_000);
  return seconds === 0 ? `${minutes}m` : `${minutes}m ${seconds}s`;
}

const MONTHS = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
] as const;

/** Relative timestamp for the session rail: `just now`, `2m ago`, `Dec 12`. */
export function formatRelativeTime(timestampMs: number, nowMs: number = Date.now()): string {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) {
    return '—';
  }
  const delta = nowMs - timestampMs;
  if (delta < 45_000) {
    return 'just now';
  }
  if (delta < 3_600_000) {
    return `${Math.max(1, Math.round(delta / 60_000))}m ago`;
  }
  if (delta < 86_400_000) {
    return `${Math.floor(delta / 3_600_000)}h ago`;
  }
  if (delta < 7 * 86_400_000) {
    return `${Math.floor(delta / 86_400_000)}d ago`;
  }
  const date = new Date(timestampMs);
  const label = `${MONTHS[date.getMonth()] ?? ''} ${date.getDate()}`;
  const sameYear = new Date(nowMs).getFullYear() === date.getFullYear();
  return sameYear ? label : `${label}, ${date.getFullYear()}`;
}

/** Local 24-hour clock label (`14:02`) for turn headers. */
export function formatClock(timestampMs: number | null | undefined): string {
  if (timestampMs === null || timestampMs === undefined || !Number.isFinite(timestampMs)) {
    return '';
  }
  const date = new Date(timestampMs);
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`;
}

/** Model id without a provider namespace (`anthropic/claude-…` → `claude-…`). */
export function shortModelName(modelId: string): string {
  const trimmed = modelId.trim();
  const slash = trimmed.lastIndexOf('/');
  return slash >= 0 ? trimmed.slice(slash + 1) : trimmed;
}

/**
 * Curated friendly labels for curated model ids (T16) — OpenRouter free
 * models + OpenCode models (which require an OpenCode API key; no Free suffix).
 * Kept in sync with `free_model_label` in `apps/desktop/src-tauri/src/setup.rs`;
 * raw ids stay in data/tooltips. Unknown ids fall through to the generic token
 * logic below.
 */
export const FREE_MODEL_LABELS: Record<string, string> = {
  // OpenCode models (require an OpenCode API key / plan — never marked Free)
  'big-pickle': 'Big Pickle',
  'muse-ember-1.1-free': 'Muse Ember 1.1',
  'deepseek-v4.1-flash-free': 'DeepSeek V4.1 Flash',
  'mimo-v2.6-flash-free': 'MiMo V2.6 Flash',
  'nemotron-3.5-super-vl-free': 'Nemotron 3.5 Super VL',
  'nemotron-3.5-lightning-free': 'Nemotron 3.5 Lightning',
  'hy4-flash-free': 'Hy4 Flash',
  'iceman-free': 'Iceman',
  'subq-savant-1.4-free': 'SubQ Savant 1.4',
  'flint-v1.1-free': 'Flint 1.1',
  // OpenRouter free tier
  'meta/muse-ember-1.1:free': 'Muse Ember 1.1 Free',
  'openrouter/free': 'OpenRouter Free',
  'scaledown/toolcall-fast:free': 'Toolcall Fast (free)',
  'scaledown/toolcall:free': 'Toolcall (free)',
  '~recursive/flint-latest:free': 'Flint Latest (free)',
  'recursive/flint-v1.1:free': 'Flint 1.1 (free)',
  'liquid/lfm-3-1.7b:free': 'LFM 3 1.7B (free)',
  'nvidia/nemotron-3.5-super-vl:free': 'Nemotron 3.5 Super VL (free)',
  '~z-ai/glm-latest:free': 'GLM Latest (free)',
  'z-ai/glm-5.3:free': 'GLM 5.3 (free)',
  'nvidia/nemotron-3.5-lightning:free': 'Nemotron 3.5 Lightning (free)',
  'nvidia/nemotron-3-ultra-550b-a55b:free': 'Nemotron 3 Ultra 550B A55B (free)',
  'nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free': 'Nemotron 3 Nano Omni 30B A3B (free)',
  'google/gemma-4-26b-a4b-it:free': 'Gemma 4 26B A4B (free)',
  'google/gemma-4-31b-it:free': 'Gemma 4 31B (free)',
};

/** Words whose friendly spelling differs from plain capitalization. */
const MODEL_WORD_LABELS: Record<string, string> = {
  gpt: 'GPT',
  chatgpt: 'ChatGPT',
  deepseek: 'DeepSeek',
  openai: 'OpenAI',
  anthropic: 'Anthropic',
  ai: 'AI',
  glm: 'GLM',
};

function modelTokenLabel(token: string): string {
  const known = MODEL_WORD_LABELS[token];
  if (known) return known;
  // Bare numbers and dotted versions (`4`, `4.1`, `20241022`) stay as-is.
  if (/^\d+(?:\.\d+)*$/.test(token)) return token;
  // Size suffixes read as units (`70b` → `70B`, `8b` → `8B`) while model
  // qualifiers such as GPT-4o keep their lowercase letter.
  const suffixed = /^(\d+(?:\.\d+)*)([a-z])$/.exec(token);
  if (suffixed) {
    const digits = suffixed[1] ?? '';
    const suffix = suffixed[2] ?? '';
    return `${digits}${['b', 'm', 'k'].includes(suffix) ? suffix.toUpperCase() : suffix}`;
  }
  // Letter+digit tokens (`qwen3`, `o3`, `r1`, `v2`) already carry a version.
  return `${token.charAt(0).toUpperCase()}${token.slice(1)}`;
}

/**
 * Friendly display name for a model id, e.g. `claude-sonnet-4-5` →
 * `Claude Sonnet 4.5`, `gpt-4.1` → `GPT-4.1`, `muse-ember-1.1` → `Muse Ember
 * 1.1`. Provider namespaces are dropped first, so `anthropic/claude-sonnet-4-5`
 * reads the same as the bare id.
 *
 * Raw ids stay in the data, tooltips (`title`) and `shortModelName`; this is
 * only for visible labels. Unknown ids fall back to capitalized tokens with
 * adjacent bare version numbers joined by dots.
 */
export function modelDisplayName(modelId: string): string {
  const curated = FREE_MODEL_LABELS[modelId.trim()];
  if (curated) {
    return curated;
  }
  const raw = shortModelName(modelId);
  if (raw.length === 0) {
    return 'Unknown model';
  }
  const tokens = raw
    .toLowerCase()
    .split(/[-_\s:]+/)
    .filter((token) => token.length > 0);
  const parts: string[] = [];
  let index = 0;
  while (index < tokens.length) {
    const token = tokens[index] ?? '';
    const next = tokens[index + 1];
    // `claude-sonnet-4-5` → `4.5`, `claude-3-5-sonnet` → `3.5`: adjacent bare
    // numbers are one dotted version unless the second looks like a date.
    if (
      /^\d+$/.test(token) &&
      next !== undefined &&
      /^\d+$/.test(next) &&
      next.length < 4
    ) {
      parts.push(`${token}.${next}`);
      index += 2;
      continue;
    }
    parts.push(modelTokenLabel(token));
    index += 1;
  }
  let label = '';
  for (const part of parts) {
    if (label.length === 0) {
      label = part;
    } else if (label === 'GPT' && /^\d/.test(part)) {
      // OpenAI keeps a hyphen between the family and version: `GPT-4.1`.
      label = `${label}-${part}`;
    } else {
      label = `${label} ${part}`;
    }
  }
  return label.length > 0 ? label : 'Unknown model';
}

/** Compact context-window label: `200k`, `1M`, `8k`. */
export function formatContextWindow(tokens: number): string {
  const value = Number.isFinite(tokens) ? Math.max(0, tokens) : 0;
  if (value < 1_000) {
    return String(Math.round(value));
  }
  if (value >= 1_000_000) {
    return `${trimZero((value / 1_000_000).toFixed(1))}M`;
  }
  return `${Math.round(value / 1_000)}k`;
}

/** Pretty-print arbitrary tool arguments without ever throwing. */
export function prettyJson(value: unknown): string {
  if (value === undefined) {
    return 'null';
  }
  try {
    return JSON.stringify(value, null, 2) ?? 'null';
  } catch {
    return String(value);
  }
}

/** Collapse whitespace and clip a long single-line label. */
export function truncate(text: string, max: number): string {
  const clean = text.replace(/\s+/g, ' ').trim();
  if (clean.length <= max) {
    return clean;
  }
  return `${clean.slice(0, Math.max(0, max - 1)).trimEnd()}…`;
}

function argString(args: unknown, key: string): string | null {
  if (args === null || typeof args !== 'object') {
    return null;
  }
  const value = (args as Record<string, unknown>)[key];
  return typeof value === 'string' ? value : null;
}

/**
 * One-line argument summary for the timeline strip and inspector subtitle.
 * Purely presentational: the full JSON stays available in the inspector.
 */
export function summarizeToolCall(name: string, args: unknown): string {
  const tool = name.toLowerCase();
  const path = argString(args, 'path') ?? argString(args, 'file_path') ?? argString(args, 'filePath');
  switch (tool) {
    case 'cd':
      return path ? truncate(path, 84) : 'Workspace root';
    case 'read':
    case 'edit':
    case 'write':
      return path ? truncate(path, 84) : '';
    case 'bash':
    case 'shell': {
      const command = argString(args, 'command');
      return command ? truncate(command, 96) : '';
    }
    case 'glob':
    case 'grep': {
      const pattern = argString(args, 'pattern') ?? '';
      const where = argString(args, 'path');
      return truncate(where ? `${pattern} · ${where}` : pattern, 84);
    }
    case 'list':
      return path ? truncate(path, 84) : '.';
    case 'webfetch':
      return truncate(argString(args, 'url') ?? '', 96);
    case 'websearch':
      return truncate(argString(args, 'query') ?? '', 96);
    case 'question': {
      // The live dock renders the native validated form. A saved model call
      // may still contain the serialized list. Keep prompts and choices out
      // of timeline labels, including the generic string fallback below.
      if (!args || typeof args !== 'object' || 'mcp' in args || !('questions' in args)) return '';
      let rows = args.questions;
      if (typeof rows === 'string') {
        if (rows.length > 320 * 1024 || !rows.trimStart().startsWith('[')) return '';
        try { rows = JSON.parse(rows) as unknown; } catch { return ''; }
      }
      if (!Array.isArray(rows) || !rows.length || rows.length > 8 ||
          !rows.every(row => row && typeof row === 'object' && !('mcp' in row) &&
            typeof row.question === 'string' && row.question.trim())) return '';
      return rows.length === 1 ? '1 question' : rows.length + ' questions';
    }
    case 'todowrite': {
      const todos =
        args !== null && typeof args === 'object'
          ? (args as Record<string, unknown>).todos
          : undefined;
      return Array.isArray(todos)
        ? `${todos.length} ${todos.length === 1 ? 'task' : 'tasks'}`
        : '';
    }
    case 'apply_patch':
      return patchArgumentSummary(args);
    case 'patch':
      return 'patch';
    case 'subagent': {
      const title = argString(args, 'description');
      const action = argString(args, 'action');
      const thread = argString(args, 'thread');
      if (title) return truncate(title, 72);
      if (action && action !== 'run') return truncate(thread ? `${action} · ${thread}` : action, 72);
      const prompt = argString(args, 'prompt');
      return prompt ? truncate(prompt, 72) : '';
    }
    default: {
      if (args !== null && typeof args === 'object') {
        for (const value of Object.values(args as Record<string, unknown>)) {
          if (typeof value === 'string' && value.trim().length > 0) {
            return truncate(value, 84);
          }
        }
      }
      return '';
    }
  }
}

/** `1 step` / `2 steps`. */
export function pluralize(count: number, singular: string, plural?: string): string {
  return `${count} ${count === 1 ? singular : (plural ?? `${singular}s`)}`;
}
