import type { OpenCodeSettingKey, OpenCodeSettingsPreview } from '../contract';

export const importLabels = {
  default_model: 'Default model',
  build_model: 'Build model',
  plan_model: 'Plan model',
  explore_model: 'Explore subagent model',
  general_model: 'General subagent model',
  title_model: 'Title generation model',
  compaction_model: 'Summary model',
  automatic: 'Automatic summaries',
  background: 'Background summaries',
  buffer: 'Space reserved for summaries',
  keep_tokens: 'Recent tokens to keep',
  default_agent: 'Built-in agent for new chats',
} satisfies Record<OpenCodeSettingKey, string>;

export const agentNotices = {
  policy: 'Skipped the default agent because its permissions or tool restrictions cannot be imported.',
  route: 'Skipped the default agent because Build and Plan use different models.',
  saved: 'Kept your existing default agent.',
  unsupported: 'Only an unmodified built-in Build or Plan default can be imported.',
} satisfies Record<NonNullable<OpenCodeSettingsPreview['default_agent_notice']>, string>;

export function settingValue(key: OpenCodeSettingKey, value: string | null): string {
  if (value === null) return 'Not set';
  if (value === '(other)') return 'Other setting';
  if (key === 'default_agent') return value === 'plan' ? 'Plan (read-only)' : 'Build (can edit)';
  if (key === 'automatic' || key === 'background') return value === 'true' ? 'On' : 'Off';
  if ((key === 'buffer' || key === 'keep_tokens') && !value.endsWith('%')) {
    return value + (value === '1' ? ' token' : ' tokens');
  }
  return value;
}

function validValue(key: OpenCodeSettingKey, value: unknown): value is string {
  if (typeof value !== 'string' || !value.length || value.length > 256) return false;
  if (key === 'default_agent') return value === 'plan' || value === 'build';
  if (key.endsWith('_model')) {
    return /^[A-Za-z0-9._:+-]+\/[A-Za-z0-9._:/+-]+$/.test(value) &&
      !value.includes('//') && !value.includes(':/') && !value.split('/').some((part) => part === '.' || part === '..');
  }
  if (key === 'automatic' || key === 'background') return value === 'true' || value === 'false';
  if (key === 'buffer' && value.endsWith('%')) {
    return value.length <= 24 && /^[1-9]\d?(?:\.\d+)?%$/.test(value) && Number(value.slice(0, -1)) < 100;
  }
  return /^(0|[1-9]\d{0,9})$/.test(value) && Number(value) <= 0xffff_ffff;
}

function count(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 && value <= 0xffff_ffff;
}

/** A review is all or nothing. Keep only bounded display values and the
 * opaque receipt, never extra fields, file paths, host errors or JSON. */
export function checkedPreview(input: OpenCodeSettingsPreview): OpenCodeSettingsPreview | null {
  const limit = Object.keys(importLabels).length;
  if (!input || typeof input.review_id !== 'string' ||
      !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(input.review_id) ||
      !count(input.skipped) || !count(input.unchanged) || !Array.isArray(input.choices) ||
      input.choices.length + input.unchanged > limit) return null;
  const choices: OpenCodeSettingsPreview['choices'] = [];
  const seen = new Set<OpenCodeSettingKey>();
  for (const entry of input.choices) {
    if (!entry || typeof entry.key !== 'string' || !Object.hasOwn(importLabels, entry.key)) return null;
    const { key, value, current, ready } = entry;
    if (key === 'default_agent' && current !== null) return null;
    if (seen.has(key) || typeof ready !== 'boolean' || (!ready && !key.endsWith('_model')) ||
        !validValue(key, value) || current === value ||
        !(current === null || current === '(other)' || validValue(key, current))) return null;
    seen.add(key);
    choices.push({ key, value, current, ready });
  }
  const review: OpenCodeSettingsPreview = {
    review_id: input.review_id, skipped: input.skipped, unchanged: input.unchanged, choices,
  };
  const notice = input.default_agent_notice;
  if (notice !== undefined) {
    if (typeof notice !== 'string' || !Object.hasOwn(agentNotices, notice) ||
        !input.skipped || seen.has('default_agent') || choices.length + input.unchanged >= limit) return null;
    review.default_agent_notice = notice;
  }
  return review;
}

/** Send only a nonempty, exact selection in the order it was presented. */
export function selectedSettings(review: OpenCodeSettingsPreview, keys: readonly OpenCodeSettingKey[]) {
  const selected = review.choices.filter((entry) => entry.ready && keys.includes(entry.key));
  if (!selected.length || selected.length !== keys.length) return null;
  return selected.map((entry) => entry.key);
}
