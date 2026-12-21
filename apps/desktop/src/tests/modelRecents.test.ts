// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { buildModelPicker } from '../lib/modelPicker';
import {
  clearRecentModels, loadRecentModels, normalizeRecentModels, recordRecentModel, RECENT_MODELS_KEY,
} from '../lib/modelRecents';
import { model } from './fixtures';

const a = { id: 'gpt-6.3-sol', provider: 'openai' };
const b = { id: 'openai/gpt-6.3-sol', provider: 'openrouter' };
const c = { id: 'claude-opus-4-6', provider: 'anthropic' };
const other = { id: a.id, provider: 'other' };
const catalog = [model(a), model(b), model(c), model({ id: 'next' })];
const input = {
  currentModelId: c.id, hiddenIds: [], favouriteIds: [a.id], recentModels: [other, a, c, b, c], query: '',
};

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe('recent model choices', () => {
  it('retains only five unique exact routes, newest first and without other fields', () => {
    for (let index = 0; index < 6; index++) recordRecentModel({ ...a, id: String(index) });
    expect(loadRecentModels().map((entry) => entry.id)).toEqual(['5', '4', '3', '2', '1']);
    const extra = { ...a, sessionId: 'private', prompt: 'Never stored', api_key: 'do not copy' };
    for (const route of [a, b, other, extra]) recordRecentModel(route);
    expect(loadRecentModels()).toEqual([a, other, b, { ...a, id: '5' }, { ...a, id: '4' }]);
    expect(localStorage.getItem(RECENT_MODELS_KEY)).not.toMatch(/private|Never stored|api_key/);
    localStorage.setItem('other', 'unrelated');
    expect(clearRecentModels()).toBe(true);
    expect(localStorage.getItem(RECENT_MODELS_KEY)).toBeNull();
    expect(localStorage.getItem('other')).toBe('unrelated');
  });

  it('rejects malformed, padded, oversized or unsafe identifiers and tolerates disabled storage', () => {
    expect(normalizeRecentModels([null, 4, {}, { ...a, provider: '' }, { ...a, provider: ' openai' },
      { ...b, id: 'hidden\nline' }, { ...b, id: 'a'.repeat(513) }, { ...c, id: 'a\u0080b' }, b])).toEqual([b]);
    for (const source of ['[', 'null', '{}', ' '.repeat(32769) + JSON.stringify([a])]) {
      localStorage.setItem(RECENT_MODELS_KEY, source);
      expect(loadRecentModels()).toEqual([]);
    }
    const deny = () => { throw new Error('Unavailable'); };
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(deny);
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(deny);
    vi.spyOn(Storage.prototype, 'removeItem').mockImplementation(deny);
    expect(loadRecentModels()).toEqual([]);
    expect(recordRecentModel(b)).toEqual([b]);
    expect(clearRecentModels()).toBe(false);
  });

  it('lists Recent after Favourites, deduplicating before groups and preserving filtered counts', () => {
    const result = buildModelPicker(catalog, input);
    expect(result.groups.map((group) => group.id)).toEqual(['favourites', 'recent', 'provider:anthropic']);
    expect(result.rows.map((row) => row.id)).toEqual([a.id, c.id, b.id, 'next']);
    expect(result.matched).toBe(catalog.length);
    expect(result.visible).toBe(catalog.length);
    const filtered = buildModelPicker(catalog, { ...input, providerFilter: b.provider });
    expect(filtered.groups.map((group) => group.id)).toEqual(['recent']);
    expect(filtered.rows.map((row) => row.id)).toEqual([b.id]);
    expect(filtered.visible).toBe(1);
  });

  it('does not promote hidden, missing or reassigned routes and keeps recent picks out of search ranking', () => {
    const stale = buildModelPicker(catalog, { ...input, favouriteIds: [], hiddenIds: [b.id, c.id],
      recentModels: [other, { ...c, id: 'missing' }, b, c] });
    expect(stale.groups.some((group) => group.kind === 'recent')).toBe(false);
    expect(stale.rows.map((row) => row.id)).toEqual([a.id, 'next']);
    const found = buildModelPicker(catalog, { ...input, query: a.id, favouriteIds: [b.id] });
    expect(found.groups.some((group) => group.kind === 'recent')).toBe(false);
    expect(found.preferred).toBe(a.id);
    expect(found.rows.map((row) => row.id)).toEqual([b.id, a.id]);
  });
});
