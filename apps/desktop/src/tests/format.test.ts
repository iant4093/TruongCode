import { describe, expect, it } from 'vitest';
import {
  describeError,
  formatClock,
  formatContextWindow,
  formatCost,
  formatDuration,
  formatRelativeTime,
  formatTokens,
  modelDisplayName,
  pluralize,
  prettyJson,
  shortModelName,
  summarizeToolCall,
  truncate,
} from '../lib/format';

describe('token / cost telemetry formatting', () => {
  it('formats token counts compactly across magnitudes', () => {
    expect(formatTokens(0)).toBe('0');
    expect(formatTokens(842)).toBe('842');
    expect(formatTokens(1_234)).toBe('1.2k');
    expect(formatTokens(6_050)).toBe('6.1k');
    expect(formatTokens(12_345)).toBe('12.3k');
    expect(formatTokens(123_456)).toBe('123k');
    expect(formatTokens(1_047_576)).toBe('1M');
    expect(formatTokens(2_500_000)).toBe('2.5M');
    expect(formatTokens(-5)).toBe('0');
    expect(formatTokens(Number.NaN)).toBe('0');
  });

  it('formats USD cost with ledger precision below a dollar', () => {
    expect(formatCost(0)).toBe('$0.00');
    expect(formatCost(Number.NaN)).toBe('$0.00');
    expect(formatCost(0.00002)).toBe('<$0.0001');
    expect(formatCost(0.0012)).toBe('$0.0012');
    expect(formatCost(0.0124)).toBe('$0.0124');
    expect(formatCost(0.5)).toBe('$0.5000');
    expect(formatCost(2.5)).toBe('$2.50');
  });

  it('formats durations from milliseconds to minutes', () => {
    expect(formatDuration(null)).toBe('—');
    expect(formatDuration(undefined)).toBe('—');
    expect(formatDuration(-1)).toBe('—');
    expect(formatDuration(0)).toBe('0ms');
    expect(formatDuration(12.4)).toBe('12ms');
    expect(formatDuration(999)).toBe('999ms');
    expect(formatDuration(1_234)).toBe('1.2s');
    expect(formatDuration(5_000)).toBe('5s');
    expect(formatDuration(65_000)).toBe('1m 5s');
    expect(formatDuration(120_000)).toBe('2m');
  });

  it('formats context windows and model names', () => {
    expect(formatContextWindow(200_000)).toBe('200k');
    expect(formatContextWindow(1_047_576)).toBe('1M');
    expect(formatContextWindow(8_192)).toBe('8k');
    expect(shortModelName('anthropic/claude-sonnet-4-5')).toBe('claude-sonnet-4-5');
    expect(shortModelName('claude-haiku-4-5')).toBe('claude-haiku-4-5');
    expect(shortModelName('  gpt-4.1  ')).toBe('gpt-4.1');
  });
});

describe('friendly model display names', () => {
  it('names the catalog Claude and GPT models like opencode', () => {
    expect(modelDisplayName('claude-sonnet-4-5')).toBe('Claude Sonnet 4.5');
    expect(modelDisplayName('claude-haiku-4-5')).toBe('Claude Haiku 4.5');
    expect(modelDisplayName('gpt-4.1')).toBe('GPT-4.1');
  });

  it('names Muse Ember 1.1 and other reasoning models with version dots', () => {
    expect(modelDisplayName('muse-ember-1.1')).toBe('Muse Ember 1.1');
    expect(modelDisplayName('claude-opus-4-1')).toBe('Claude Opus 4.1');
    expect(modelDisplayName('claude-3-5-sonnet-20241022')).toBe(
      'Claude 3.5 Sonnet 20241022',
    );
    expect(modelDisplayName('o3-mini')).toBe('O3 Mini');
    expect(modelDisplayName('deepseek-r1')).toBe('DeepSeek R1');
    expect(modelDisplayName('gemini-2.5-flash')).toBe('Gemini 2.5 Flash');
  });

  it('uses friendly curated names for curated models (T16)', () => {
    expect(modelDisplayName('big-pickle')).toBe('Big Pickle');
    expect(modelDisplayName('deepseek-v4.1-flash-free')).toBe('DeepSeek V4.1 Flash');
    expect(modelDisplayName('muse-ember-1.1-free')).toBe('Muse Ember 1.1');
    expect(modelDisplayName('mimo-v2.6-flash-free')).toBe('MiMo V2.6 Flash');
    expect(modelDisplayName('subq-savant-1.4-free')).toBe('SubQ Savant 1.4');
    expect(modelDisplayName('flint-v1.1-free')).toBe('Flint 1.1');
    expect(modelDisplayName('openrouter/free')).toBe('OpenRouter Free');
    expect(modelDisplayName('meta/muse-ember-1.1:free')).toBe('Muse Ember 1.1 Free');
    expect(modelDisplayName('z-ai/glm-5.3:free')).toBe('GLM 5.3 (free)');
    expect(modelDisplayName('nvidia/nemotron-3.5-super-vl:free')).toBe(
      'Nemotron 3.5 Super VL (free)',
    );
    expect(modelDisplayName('google/gemma-4-31b-it:free')).toBe('Gemma 4 31B (free)');
    // Non-free ids keep the generic token path.
    expect(modelDisplayName('deepseek/deepseek-v4.1-flash-1214')).toBe(
      'DeepSeek V4.1 Flash 1214',
    );
  });

  it('drops provider namespaces so prefixed ids read the same', () => {
    expect(modelDisplayName('anthropic/claude-sonnet-4-5')).toBe('Claude Sonnet 4.5');
    expect(modelDisplayName('openai/gpt-4.1')).toBe('GPT-4.1');
    expect(modelDisplayName('openrouter/muse-ember-1.1')).toBe('Muse Ember 1.1');
  });

  it('falls back to capitalized tokens for unknown and custom ids', () => {
    expect(modelDisplayName('local/qwen3-coder')).toBe('Qwen3 Coder');
    expect(modelDisplayName('my_custom-model-v2')).toBe('My Custom Model V2');
    expect(modelDisplayName('llama-3.3-70b')).toBe('Llama 3.3 70B');
    expect(modelDisplayName('gpt-4o-mini')).toBe('GPT-4o Mini');
    expect(modelDisplayName('gpt-5-nano')).toBe('GPT-5 Nano');
  });

  it('handles whitespace and empty ids without throwing', () => {
    expect(modelDisplayName('  gpt-4.1  ')).toBe('GPT-4.1');
    expect(modelDisplayName('')).toBe('Unknown model');
    expect(modelDisplayName('   ')).toBe('Unknown model');
  });
});

describe('time formatting', () => {
  const now = Date.UTC(2026, 11, 14, 18, 0, 0);

  it('formats relative timestamps for the session rail', () => {
    expect(formatRelativeTime(now - 10_000, now)).toBe('just now');
    expect(formatRelativeTime(now - 120_000, now)).toBe('2m ago');
    expect(formatRelativeTime(now - 3 * 3_600_000, now)).toBe('3h ago');
    expect(formatRelativeTime(now - 2 * 86_400_000, now)).toBe('2d ago');
    expect(formatRelativeTime(now - 40 * 86_400_000, now)).toBe('Nov 4');
    expect(formatRelativeTime(now - 400 * 86_400_000, now)).toBe('Nov 9, 2025');
    expect(formatRelativeTime(0, now)).toBe('—');
    expect(formatRelativeTime(Number.NaN, now)).toBe('—');
  });

  it('treats future timestamps as just now (clock skew)', () => {
    expect(formatRelativeTime(now + 30_000, now)).toBe('just now');
  });

  it('formats a 24h clock label', () => {
    const date = new Date(2026, 11, 14, 9, 5, 0);
    expect(formatClock(date.getTime())).toBe('09:05');
    expect(formatClock(null)).toBe('');
  });
});

describe('tool argument summaries', () => {
  it('summarizes the built-in tools for the timeline strip', () => {
    expect(summarizeToolCall('read', { path: 'src/lib.rs', offset: 1 })).toBe('src/lib.rs');
    expect(summarizeToolCall('edit', { path: 'src/lib.rs', old_string: 'a', new_string: 'b' })).toBe(
      'src/lib.rs',
    );
    expect(summarizeToolCall('write', { path: 'docs/new.md', content: '# hi' })).toBe('docs/new.md');
    expect(summarizeToolCall('bash', { command: 'cargo test --workspace' })).toBe(
      'cargo test --workspace',
    );
    expect(summarizeToolCall('grep', { pattern: 'TODO', path: 'crates' })).toBe('TODO · crates');
    expect(summarizeToolCall('glob', { pattern: '**/*.rs' })).toBe('**/*.rs');
    expect(summarizeToolCall('list', {})).toBe('.');
    expect(summarizeToolCall('webfetch', { url: 'https://example.com/docs' })).toBe(
      'https://example.com/docs',
    );
    expect(summarizeToolCall('todowrite', { todos: [{}, {}, {}] })).toBe('3 tasks');
    expect(summarizeToolCall('todowrite', { todos: [{}] })).toBe('1 task');
    expect(
      summarizeToolCall('apply_patch', {
        patch: '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-c\n+d\n',
      }),
    ).toBe('a.txt +1 more');
    expect(summarizeToolCall('subagent', { prompt: 'Find where sessions are stored' })).toBe(
      'Find where sessions are stored',
    );
  });

  it('summarizes a websearch query and ignores the optional provider', () => {
    expect(
      summarizeToolCall('websearch', { query: 'opencode official website', provider: 'tavily' }),
    ).toBe('opencode official website');
    expect(summarizeToolCall('websearch', { query: '  rust news  ' })).toBe('rust news');
    expect(summarizeToolCall('websearch', { provider: 'exa' })).toBe('');
  });

  it('falls back to the first string argument and never throws', () => {
    expect(summarizeToolCall('custom_tool', { count: 3, query: 'find me' })).toBe('find me');
    expect(summarizeToolCall('custom_tool', null)).toBe('');
    expect(summarizeToolCall('custom_tool', undefined)).toBe('');
    expect(summarizeToolCall('bash', { command: 'x'.repeat(200) })).toHaveLength(96);
  });

  it('pretty-prints JSON safely', () => {
    expect(prettyJson({ a: 1, b: ['x'] })).toBe('{\n  "a": 1,\n  "b": [\n    "x"\n  ]\n}');
    expect(prettyJson(null)).toBe('null');
    expect(prettyJson(undefined)).toBe('null');
    const cyclic: Record<string, unknown> = {};
    cyclic.self = cyclic;
    expect(prettyJson(cyclic)).toBe('[object Object]');
  });
});

describe('misc formatting helpers', () => {
  it('truncates long labels with an ellipsis', () => {
    expect(truncate('short', 10)).toBe('short');
    expect(truncate('a  b\n c', 10)).toBe('a b c');
    expect(truncate('abcdefghij', 5)).toBe('abcd…');
  });

  it('pluralizes', () => {
    expect(pluralize(1, 'step')).toBe('1 step');
    expect(pluralize(2, 'step')).toBe('2 steps');
    expect(pluralize(3, 'file')).toBe('3 files');
  });

  it('describes unknown errors / Tauri string rejections', () => {
    expect(describeError(new Error('boom'))).toBe('boom');
    expect(describeError('a clean string error')).toBe('a clean string error');
    expect(describeError(null)).toBe('Unexpected error');
    expect(describeError({ code: 7 })).toBe('{"code":7}');
    expect(describeError('')).toBe('Unexpected error');
  });
});

it('summarizes a serialized question list like a native list without exposing labels or malformed input', () => {
  const prompt = { question: 'PRIVATE prompt', options: [{ label: 'PRIVATE choice' }] };
  for (const rows of [[prompt], [prompt, prompt]]) {
    const label = rows.length === 1 ? '1 question' : '2 questions';
    expect(summarizeToolCall('question', { questions: rows })).toBe(label);
    expect(summarizeToolCall('question', { questions: JSON.stringify(rows) })).toBe(label);
  }
  for (const questions of ['[PRIVATE', 'PRIVATE', ' '.repeat(320 * 1024) + JSON.stringify([prompt]),
    JSON.stringify(JSON.stringify([prompt])), [1], [], Array(9).fill(prompt),
    JSON.stringify([{ ...prompt, mcp: {} }])]) {
    expect(summarizeToolCall('question', { questions, label: 'PRIVATE' })).toBe('');
  }
  expect(summarizeToolCall('question', { questions: [prompt], mcp: {} })).toBe('');
});
