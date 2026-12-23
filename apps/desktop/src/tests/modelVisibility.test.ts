import { expect, it } from 'vitest';
import { modelCost } from '../lib/modelPicker';
import { groupModelsByProvider, reviewedModelGroup } from '../lib/settings';
import { model } from './fixtures';

const release = { name: 'Étoile 3', family: 'nebula', released: '2026-01-01' };
const one = model({ id: 'opaque-1', provider: 'relay', release });
const two = model({ id: 'opaque-2', provider: 'relay', release });
const free = model({ id: 'no-cost', provider: 'relay', release, input_cost_per_mtok: 0, output_cost_per_mtok: 0 });
const other = model({ id: 'unrelated', provider: 'relay' });

it('classifies known, mixed and unreported costs consistently with the human picker', () => {
  expect(modelCost(free)).toBe('free');
  expect(modelCost({ ...free, provider: 'opencode' })).toBe('unknown');
  expect(modelCost({ ...free, pricing_unknown: true })).toBe('unknown');
  expect(modelCost({ ...one, pricing_unknown: true })).toBe('unknown');
  expect(modelCost({ ...one, output_cost_per_mtok: -1 })).toBe('unknown');
  expect(modelCost({ ...one, output_cost_per_mtok: NaN })).toBe('unknown');
  expect(modelCost({ ...free, input_cost_per_mtok: 0.0001 })).toBe('priced');
  expect(modelCost({ ...free, output_cost_per_mtok: 1 })).toBe('priced');
});

it('resolves the first serving provider before matching a price or a release alias', () => {
  const later = { ...free, id: one.id, provider: 'other' };
  const catalog = [one, later, two, free, other];
  const result = groupModelsByProvider(catalog, 'étoile', 'free');
  expect(result.total).toBe(4);
  expect(result.matching).toBe(1);
  expect(result.groups.map((group) => group.models)).toEqual([[free]]);
  expect(groupModelsByProvider(catalog, 'nebula', 'priced').groups[0].models).toEqual([one, two]);
  expect(groupModelsByProvider(catalog, 'other', 'unknown').groups).toHaveLength(0);
  const interleaved = [one, { ...free, provider: 'other', id: 'other-free' }, free];
  expect(groupModelsByProvider(interleaved, '', 'free').groups.map((group) => group.providerId))
    .toEqual(['relay', 'other']);
});

it('rejects stale provider groups on removal, new matches, changes of owner, aliases or prices', () => {
  const review = { ids: [one.id, two.id], query: 'étoile', price: 'priced' as const };
  const ids = (rows: typeof one[]) => reviewedModelGroup(rows, 'relay', review);
  expect(ids([one, other, free, two])).toEqual(review.ids);
  expect(ids([one, two, { ...one, provider: 'other' }])).toEqual(review.ids);
  expect(ids([one])).toBeNull();
  expect(ids([{ ...one, provider: 'other' }, one, two])).toBeNull();
  expect(ids([one, two, { ...two, id: 'third' }])).toBeNull();
  expect(ids([one, { ...two, pricing_unknown: true }])).toBeNull();
  expect(ids([one, { ...two, release: undefined }])).toBeNull();
  expect(ids([one, { ...two, id: one.id }])).toBeNull();
  expect(ids([])).toBeNull();
  expect(reviewedModelGroup([one, two], 'relay', { ...review, ids: [one.id, one.id] })).toBeNull();
});
