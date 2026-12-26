import { describe, expect, it } from 'vitest';
import type { CompactionOverview, CompactionSettings } from '../contract';
import {
  compactionFields, compactionOverrides, compactionPreview, parseCompaction, sameCompaction, validCompaction,
} from '../lib/compactionSettings';

const saved: CompactionSettings = {
  automatic: true, background: false, model: null, buffer: null, keep_tokens: null, native_models: [],
};
const overview: CompactionOverview = {
  saved, effective: saved, model_available: true, window: 120000, trigger_tokens: 100000,
  native_routes: [], native_available: [], native_active: false, native_hidden: false, native_ready: false,
};

describe('summary defaults', () => {
  it('distinguishes empty defaults from zero and accepts the complete token range', () => {
    for (const n of [null, 0, 1, 10, 0xffff_ffff]) {
      const original = { ...saved, buffer: n, keep_tokens: n };
      expect(parseCompaction(compactionFields(original))).toEqual({
        settings: original, keepError: false, bufferError: false,
      });
    }
    expect(sameCompaction(saved, { ...saved, buffer: 0 })).toBe(false);
    expect(sameCompaction(saved, { ...saved, keep_tokens: 0 })).toBe(false);
  });

  it('checks percentages as decimals and compares canonical host output', () => {
    const fields = compactionFields(saved);
    for (const value of ['1%', '1.000%', '27.5%', '99.999%', '12.' + '0'.repeat(60) + '%']) {
      const parsed = parseCompaction({ ...fields, buffer: value }).settings;
      expect(parsed).not.toBeNull();
      expect(parsed?.buffer).toBe(Number.parseFloat(value) + '%');
      expect(sameCompaction(parsed!, { ...saved, buffer: value })).toBe(true);
      expect(parseCompaction({ ...fields, keep: value }).keepError).toBe(true);
    }
    for (const value of ['0%', '01%', '100%', '1.%', '.5%', '99.9999999999999999999%', '1e1%', '12.' + '0'.repeat(61) + '%']) {
      expect(parseCompaction({ ...fields, buffer: value })).toMatchObject({ bufferError: true, settings: null });
    }
  });

  it('refuses malformed tokens without treating invalid inputs as a reset', () => {
    for (const value of [' ', '1 ', ' 1', '-1', '-0', '+3', '1.5', '0x100', '1e5', '1,000', '4294967296', '0'.repeat(65)]) {
      expect(parseCompaction({ ...compactionFields(saved), buffer: value, keep: value }))
        .toEqual({ bufferError: true, keepError: true, settings: null });
    }
  });

  it('never invents missing host settings or treats invalid versions as writable', () => {
    expect(validCompaction(overview)).toBe(true);
    expect(validCompaction(undefined)).toBe(false);
    expect(validCompaction({ ...overview, saved: { ...saved, native_models: ['unlisted'] } })).toBe(false);
    expect(validCompaction({ ...overview, native_available: ['bad', 'bad'] })).toBe(false);
    expect(validCompaction({ ...overview, native_ready: undefined } as unknown as CompactionOverview)).toBe(false);
    expect(validCompaction({ ...overview, effective: { ...saved, native_models: ['unsaved'] } })).toBe(false);
    const native = { ...saved, native_models: ['gpt-6.3-astra'] };
    expect(sameCompaction(native, saved)).toBe(false);
    expect(parseCompaction(compactionFields(native)).settings).toEqual(native);
    for (const change of [
      { model_available: undefined }, { window: -1 }, { trigger_tokens: Infinity },
      { effective: undefined }, { saved: { ...saved, model: 'bad\nmodel' } },
      { saved: { ...saved, buffer: '20' } }, { saved: { ...saved, keep_tokens: -1 } },
      { saved: { ...saved, automatic: undefined } }, { effective: { ...saved, background: 1 } },
    ]) {
      expect(validCompaction({ ...overview, ...change } as CompactionOverview)).toBe(false);
    }
  });

  it('uses the host threshold and identifies workspace overrides without labeling model fallback as one', () => {
    const global = { ...saved, model: 'unavailable', background: true };
    const active = { ...overview, saved: global, model_available: false, effective: { ...saved, buffer: '12%', keep_tokens: 0 } };
    expect(compactionPreview(active)).toContain((100000).toLocaleString() + ' of ' + (120000).toLocaleString());
    expect(compactionPreview(active)).toContain('Reserve 12%');
    expect(compactionPreview(active)).toContain('Keep 0 tokens');
    expect(compactionOverrides(active)).toEqual(['background summaries', 'the reserve', 'recent tokens']);
    const manual = { ...active, effective: { ...saved, automatic: false } };
    expect(compactionPreview(manual)).toBe('Manual summaries');
    expect(compactionOverrides(manual)).toEqual(['automatic summaries']);
    expect(compactionPreview({ ...overview, window: null, trigger_tokens: null })).toBe('Automatic summaries');
  });
});

it('rejects inconsistent provider readiness, order and activation in native summary settings', () => {
  const ids = ['gpt-6-luna', 'grok-4.7'];
  const choices = { ...saved, native_models: ids };
  const active = { model: ids[0], provider: 'openai', ready: true, active: true } as const;
  const offline = { model: ids[1], provider: 'xai', ready: false, active: false } as const;
  const current = {
    ...overview, saved: choices, effective: { ...choices, native_models: [ids[0]] },
    native_available: ids, native_ready: true, native_active: true, native_routes: [active, offline],
  };
  expect(validCompaction(current)).toBe(true);
  for (const invalid of [
    { native_routes: null }, { native_routes: [] }, { native_routes: [offline, active] },
    { native_routes: [active, { ...offline, active: true }] },
    { native_routes: [{ ...active, provider: 'gateway' }, offline] },
    { native_routes: [active, { ...offline, ready: 'false' }] },
    { native_active: false }, { native_ready: false }, { effective: choices },
    { effective: saved },
  ]) {
    expect(validCompaction({ ...current, ...invalid } as CompactionOverview)).toBe(false);
  }
});
