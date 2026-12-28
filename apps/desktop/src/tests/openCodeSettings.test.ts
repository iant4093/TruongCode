import { expect, it } from 'vitest';
import type { OpenCodeSettingKey, OpenCodeSettingsPreview } from '../contract';
import { checkedPreview, importLabels, selectedSettings, settingValue } from '../lib/openCodeSettings';
import { paletteSettings, searchSettings } from '../lib/settingsSearch';

const sample: OpenCodeSettingsPreview = {
  review_id: '6e256cef-ed14-401d-9403-84243ad8a25b', skipped: 8, unchanged: 0,
  choices: (Object.keys(importLabels) as OpenCodeSettingKey[]).filter((key) => key !== 'default_agent').map((key) => ({
    key,
    value: key.endsWith('_model') ? 'provider-1/family.name/model_2:v1+beta'
      : key === 'buffer' ? '17.50%' : key === 'keep_tokens' ? '4294967295' : 'false',
    current: key.endsWith('_model') ? '(other)' : null,
    ready: key !== 'explore_model',
  })),
};

const primary = { key: 'default_agent', value: 'plan', current: null, ready: true } as const;
const complete = { ...sample, choices: [...sample.choices, primary] };

it('recognizes only reviewed built-in defaults and closed sets of omission reasons', () => {
  expect(complete.choices).toHaveLength(12);
  expect(checkedPreview(complete)).toEqual(complete);
  expect(selectedSettings(complete, ['default_agent'])).toEqual(['default_agent']);
  expect(settingValue('default_agent', 'plan')).toContain('read-only');
  expect(settingValue('default_agent', 'build')).toContain('can edit');
  for (const value of ['build', 'plan']) {
    const review = { ...sample, choices: [{ ...primary, value }] };
    expect(checkedPreview(review)).toEqual(review);
  }
  for (const change of [
    { value: 'private-override' }, { value: ' plan' }, { value: 'plan\n' }, { value: 'PLAN' },
    { value: 'false' }, { value: 'explore' }, { current: '(other)' }, { current: 'build' }, { ready: false },
  ]) expect(checkedPreview({ ...sample, choices: [{ ...primary, ...change }] })).toBeNull();
  expect(checkedPreview({ ...sample, default_agent_notice: 'policy' })?.default_agent_notice).toBe('policy');
  expect(checkedPreview({ ...complete, default_agent_notice: 'policy' })).toBeNull();
  const malformed: unknown = { ...sample, default_agent_notice: 'private-override' };
  expect(checkedPreview(malformed as OpenCodeSettingsPreview)).toBeNull();
});

it('matches bounded model and compaction receipts and retains none of the unreviewed fields', () => {
  expect(sample.choices).toHaveLength(11);
  const noisy = { ...sample, path: '/private', choices: sample.choices.map((choice) => ({ ...choice, raw: 'unsafe' })) };
  expect(checkedPreview(noisy)).toEqual(sample);
  expect(checkedPreview({ ...sample, choices: [], unchanged: 11 })).toMatchObject({ choices: [], unchanged: 11 });
  expect(settingValue('general_model', null)).toBe('Not set');
  expect(settingValue('title_model', '(other)')).toBe('Other setting');
  expect(settingValue('automatic', 'false')).toBe('Off');
  expect(settingValue('background', 'true')).toBe('On');
  expect(settingValue('buffer', '0')).toBe('0 tokens');
  expect(settingValue('buffer', '17.50%')).toBe('17.50%');
  expect(settingValue('keep_tokens', '1')).toBe('1 token');
  expect(settingValue('plan_model', 'vendor/a/b')).toBe('vendor/a/b');
});

it('rejects unknown, duplicate, unavailable or empty choices and preserves review order', () => {
  expect(selectedSettings(sample, ['keep_tokens', 'plan_model'])).toEqual(['plan_model', 'keep_tokens']);
  expect(selectedSettings(sample, ['title_model', 'title_model'])).toBeNull();
  expect(selectedSettings(sample, ['title_model', 'explore_model'])).toBeNull();
  expect(selectedSettings(sample, ['__proto__' as OpenCodeSettingKey])).toBeNull();
  expect(selectedSettings(sample, [])).toBeNull();
});

it('rejects malformed receipts, paths, markup and invalid numbers as a whole', () => {
  const first = sample.choices[0]!;
  for (const change of [
    { review_id: 'not-an-id' }, { skipped: -1 }, { skipped: 1.5 }, { unchanged: 1 }, { choices: null },
    { choices: [first, first] }, { choices: [first, null] }, { choices: [...sample.choices, first] },
  ]) {
    expect(checkedPreview({ ...complete, ...change } as OpenCodeSettingsPreview)).toBeNull();
  }
  for (const change of [
    { key: 'mcp' }, { key: '__proto__' }, { value: '/path' }, { current: 'C:/Users/secret' },
    { value: '../file' }, { current: 'vendor/a\n' }, { value: 'https://example.org' },
    { current: 'provider/<img>' }, { value: 'provider/safe\u202e' }, { value: 'v/' + 'a'.repeat(255) },
    { current: first.value }, { ready: 'yes' }, { key: 'automatic', value: 'true', ready: false },
    { key: 'background', value: '0' }, { key: 'buffer', value: '0%' }, { key: 'buffer', value: '100%' },
    { key: 'buffer', value: '1.' + '0'.repeat(22) + '%' }, { key: 'keep_tokens', value: '15%' },
    { key: 'keep_tokens', value: '4294967296' }, { key: 'buffer', value: '4e3' },
  ]) {
    const row = { ...first, ...change } as typeof first;
    expect(checkedPreview({ ...sample, choices: [row] })).toBeNull();
  }
});

it('keeps OpenCode model settings and MCP imports independently discoverable', () => {
  expect(paletteSettings('settings import opencode')[0]).toMatchObject({ tab: 'models', label: 'Choose OpenCode config' });
  expect(searchSettings('JSONC summaries').flat()[0]?.tab).toBe('models');
  expect(searchSettings('import default agent').flat()[0]?.tab).toBe('models');
  expect(searchSettings('mcp import').flat()[0]?.tab).toBe('mcp');
});
