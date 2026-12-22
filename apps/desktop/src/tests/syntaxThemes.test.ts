import { expect, it, vi } from 'vitest';
import { ensureHighlighter, highlightTokens, isHighlighterReady, SHIKI_THEMES } from '../lib/highlight';

const availability = vi.hoisted(() => ({ missing: true, graphite: vi.fn() }));
vi.mock('@shikijs/themes/github-dark', async (original) => {
  const theme = await original<typeof import('@shikijs/themes/github-dark')>();
  return {
    get default() {
      availability.graphite();
      if (availability.missing) throw new Error('Optional theme not installed');
      return theme.default;
    },
  };
});

it('keeps healthy themes usable through a partial full preparation and retries only the missing one', async () => {
  expect(await ensureHighlighter('rust')).toBe(true);
  expect(availability.graphite).not.toHaveBeenCalled();
  expect(await ensureHighlighter()).toBe(false);
  expect(availability.graphite).toHaveBeenCalledOnce();
  for (const theme of SHIKI_THEMES) {
    expect(isHighlighterReady('rust', theme)).toBe(theme !== 'github-dark');
    expect(!!highlightTokens('fn ready() {}', 'rs', theme)).toBe(theme !== 'github-dark');
  }
  expect(await ensureHighlighter('ts')).toBe(true);
  expect(availability.graphite).toHaveBeenCalledOnce();
  availability.missing = false;
  expect(await ensureHighlighter()).toBe(true);
  expect(availability.graphite).toHaveBeenCalledTimes(2);
  for (const theme of SHIKI_THEMES) {
    expect(isHighlighterReady('rs', theme)).toBe(true);
    expect(isHighlighterReady('cpp', theme)).toBe(true);
  }
}, 30_000);
