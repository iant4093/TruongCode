import { expect, it } from 'vitest';
import { buildModelPicker, browseModelGroups } from '../lib/modelPicker';
import { modelPageIndex, modelWindowIndices, modelWindowRange, modelWindows } from '../lib/modelWindow';
import { model } from './fixtures';

it('indexes compact and labelled rows in rendered order, omitting folded groups and hidden models', () => {
  const models = [
    model({ id: 'a', provider: 'p', input_media: undefined }),
    model({ id: 'b', provider: 'p', input_media: { images: ['image/png'] } }),
    model({ id: 'c', provider: 'q' }),
    model({ id: 'd', provider: 'r', input_media: { pdf: 'unsupported' } }),
    model({ id: 'hidden', provider: 'r' }),
  ];
  const result = buildModelPicker(models, {
    currentModelId: 'a', favouriteIds: [], hiddenIds: ['hidden'], query: '',
  });
  const { groups } = browseModelGroups(result, new Set(['provider:q']), null);
  const layout = modelWindows(groups, { documents: 1, images: [], encodedBytes: 0 });
  expect(layout).toEqual([
    { first: 0, offsets: [0, 44, 104] },
    { first: 2, offsets: [0] },
    { first: 2, offsets: [0, 60] },
  ]);
  expect(modelWindowIndices(layout[0], [0, 0], 2, 1)).toEqual([1]);
  expect(modelWindowIndices(layout[1], [0, 0], 2, 1)).toEqual([]);
  expect(modelWindowIndices(layout[2], [0, 0], 2, 1)).toEqual([0]);
});

it('allocates one extra line for chat-only models even when media hints share it', () => {
  const models = [
    model({ id: 'first', provider: 'custom', supports_tools: false }),
    model({ id: 'second', provider: 'custom', supports_tools: false, input_media: { pdf: 'gateway' } }),
    model({ id: 'third', provider: 'custom', supports_tools: null }),
  ];
  const result = buildModelPicker(models, { currentModelId: 'first', favouriteIds: [], hiddenIds: [], query: '' });
  const { groups } = browseModelGroups(result, new Set(), null);
  expect(modelWindows(groups)).toEqual([{ first: 0, offsets: [0, 60, 120, 164] }]);
});

it('bounds visible work as the catalog grows and keeps disjoint focus pins in document order', () => {
  const offsets = Array.from({ length: 20_001 }, (_, i) => Math.floor(i / 2) * 104 + (i % 2 ? 44 : 0));
  const layout = { first: 40, offsets };
  expect(modelWindowRange(layout, -2000, 500)).toEqual([0, 0]);
  expect(modelWindowRange(layout, 2_000_000, 500)).toEqual([20_000, 20_000]);
  for (let n = 0; n < 20_000; n += 173) {
    const range = modelWindowRange(layout, offsets[n] + 8, 421);
    const rows = modelWindowIndices(layout, range, 20_039, 40);
    expect(rows[0]).toBe(0);
    expect(rows.at(-1)).toBe(19_999);
    expect(rows).toContain(n);
    expect(rows.length).toBeLessThan(25);
    expect(rows).toEqual([...new Set(rows)].sort((a, b) => a - b));
    for (let j = n; j < 20_000 && offsets[j] < offsets[n] + 429; j++) expect(rows).toContain(j);
  }
});

it('pages by actual row heights and heading gaps without stopping on a folded group', () => {
  const layout = [
    { first: 0, offsets: [0, 44, 104, 164, 224, 284, 344, 404, 464] },
    { first: 8, offsets: [0] },
    { first: 8, offsets: [0, 44, 88, 132, 176, 220, 264] },
  ];
  const tops = [30, 0, 566];
  expect(modelPageIndex(layout, tops, 350, 0, 1)).toBe(5);
  expect(modelPageIndex(layout, tops, 350, 5, -1)).toBe(0);
  expect(modelPageIndex(layout, tops, 148, 7, 1)).toBe(8);
  expect(modelPageIndex(layout, tops, 80, 8, -1)).toBe(7);
  expect(modelPageIndex(layout, tops, 50, 1, 1)).toBe(2);
  expect(modelPageIndex(layout, tops, 800, 1, 1)).toBe(13);
  expect(modelPageIndex(layout, tops, 800, 13, -1)).toBe(0);
  expect(modelPageIndex(layout, tops, 800, -1, 1)).toBeUndefined();
});
