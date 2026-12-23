import { expect, it } from 'vitest';
import {
  APPROVAL_LIFETIME, readApprovalReview, removalConfirmed, reviewCurrent,
} from '../lib/projectApprovals';
import { paletteSettings, searchSettings } from '../lib/settingsSearch';

const id = '73e2037b-4357-40c7-b4c2-70d0f9d07d89';
const inventory = ['read', 'edit', 'glob', 'grep', 'shell', 'webfetch', 'mcp', 'browser', 'subagent',
  'classify:openai/gpt-6-luna', 'classify:google/gemini-decision-1', 'classify:google/gemini-decision-2'];
const receipt = { review_id: id, groups: inventory.map((group, count) => ({ group, count: count + 1 })) };

it('keeps the nine actions and each exact paid approval distinct with trusted labels', () => {
  const review = readApprovalReview(receipt, Date.now())!;
  expect(review.id).toBe(id);
  expect(review.categories.map(({ group, count }) => ({ group, count }))).toEqual(receipt.groups);
  expect(review.categories.map(({ label }) => label)).toEqual([
    'Read files', 'Edit files', 'Find files', 'Search contents', 'Shell commands', 'Web fetch', 'MCP tools',
    'Browser', 'Subagents (excluding paid classifications)', 'Paid classifications · OpenAI GPT-6 Luna',
    'Paid classifications · Google Gemini Decision 1', 'Paid classifications · Google Gemini Decision 2',
  ]);
  expect(readApprovalReview({ review_id: id, groups: [] }, Date.now())?.categories).toEqual([]);
});

it('requires a complete private preview, a unique group, and a positive exact count', () => {
  const row = { group: 'shell', count: 1 };
  const inspect = (groups: unknown) => readApprovalReview({ review_id: id, groups }, Date.now());
  for (const value of [null, [], 'private', {}, { ...receipt, pattern: '*' }, { ...receipt, review_id: 1 },
    { ...receipt, review_id: 'not-an-id' }, { ...receipt, review_id: '00000000-0000-0000-0000-000000000000' }]) {
    expect(readApprovalReview(value, Date.now())).toBeNull();
  }
  for (const items of [{ row }, null, [null], [row, row], [row, { group: 'private' }],
    [{ ...row, pattern: '*' }], [...receipt.groups, row]]) expect(inspect(items)).toBeNull();
  for (const group of ['shell ', 'bash', 'READ', 'private', 'constructor', 'classify:*',
    'classify:google/gemini-decision-3', 'classify:google/gemini-decision-2 ', 'classify:openai/gpt-6-luna/extra']) {
    expect(inspect([row, { group, count: 1 }])).toBeNull();
  }
  for (const count of [null, false, '1', 0, -1, 1.5, 2 ** 53, NaN, Infinity]) {
    expect(inspect([{ ...row, count }])).toBeNull();
  }
});

it('requires the exact removal count and a current review including after clock changes', () => {
  const category = readApprovalReview(receipt, Date.now())!.categories[4]!;
  expect(removalConfirmed({ removed: 5 }, category)).toBe(true);
  for (const result of [null, 5, {}, { removed: '5' }, { removed: 4 }, { removed: 5, pattern: '*' }]) {
    expect(removalConfirmed(result, category)).toBe(false);
  }
  expect(APPROVAL_LIFETIME).toBe(300_000);
  expect(reviewCurrent(Date.now() - APPROVAL_LIFETIME)).toBe(false);
  expect(reviewCurrent(Date.now() + 10_000)).toBe(false);
  expect(readApprovalReview(receipt, Date.now() - APPROVAL_LIFETIME)).toBeNull();
});

it('finds saved project approvals from Settings and the command palette', () => {
  const item = { tab: 'permissions', label: 'Saved project approvals', group: 'Permissions' };
  expect(paletteSettings('settings saved project approvals')[0]).toMatchObject(item);
  for (const query of ['forget approvals', 'revoke', 'always allow']) {
    expect(searchSettings(query).flat()).toContainEqual(expect.objectContaining(item));
  }
});
