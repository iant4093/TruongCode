import { afterEach, expect, it, vi } from 'vitest';
import { prepareCppPatterns } from '../lib/cppHighlight';

afterEach(() => {
  vi.unstubAllGlobals();
  vi.doUnmock('virtual:truongcode-cpp-patterns');
  vi.resetModules();
});

it('bounds the packaged hint set and yields between expensive conversions', async () => {
  const { default: patterns } = await import('virtual:truongcode-cpp-patterns');
  expect(patterns.length).toBeGreaterThan(2);
  expect(patterns.length).toBeLessThanOrEqual(192);
  expect(patterns.every(pattern => pattern.length > 100)).toBe(true);
  expect(patterns.join('').length).toBeLessThanOrEqual(256 * 1024);
  expect(new Set(patterns).size).toBe(patterns.length);

  let elapsed = 0;
  const received: string[] = [];
  const yields: number[] = [];
  const receive = { onmessage: () => {}, close: vi.fn() };
  const send = {
    postMessage() {
      yields.push(received.length);
      queueMicrotask(() => receive.onmessage());
    },
    close: vi.fn(),
  };
  vi.stubGlobal('MessageChannel', class { port1 = receive; port2 = send; });
  vi.spyOn(performance, 'now').mockImplementation(() => elapsed);
  await prepareCppPatterns(pattern => {
    received.push(pattern);
    elapsed += 4;
  });
  expect(received).toEqual(patterns);
  expect(yields).toEqual(Array.from({ length: Math.floor((patterns.length - 1) / 2) }, (_, i) => (i + 1) * 2));
  expect(receive.close).toHaveBeenCalledOnce();
  expect(send.close).toHaveBeenCalledOnce();
});

it('releases both ports when a pattern cannot compile and skips hints without a scheduler', async () => {
  vi.spyOn(performance, 'now').mockReturnValue(0);
  const close = vi.fn();
  vi.stubGlobal('MessageChannel', class { port1 = { close }; port2 = { close }; });
  const compile = vi.fn(() => { throw new Error('unsupported'); });
  await expect(prepareCppPatterns(compile)).resolves.toBeUndefined();
  expect(compile).toHaveBeenCalledOnce();
  expect(close).toHaveBeenCalledTimes(2);
  vi.stubGlobal('MessageChannel', undefined);
  await prepareCppPatterns(compile);
  expect(compile).toHaveBeenCalledOnce();
});

it('keeps unrelated and embedded loads light and shares a failed hint request across C++ aliases', async () => {
  const load = vi.fn(() => { throw new Error('missing optional chunk'); });
  vi.doMock('virtual:truongcode-cpp-patterns', load);
  const { ensureHighlighter, isHighlighterReady, highlightTokens } = await import('../lib/highlight');
  for (const language of ['ts', 'glsl', 'regex', 'regexp', 'c']) {
    expect(await ensureHighlighter(language)).toBe(true);
    expect(isHighlighterReady(language)).toBe(true);
  }
  expect(isHighlighterReady('cpp')).toBe(false);
  expect(load).not.toHaveBeenCalled();
  expect(await Promise.all([ensureHighlighter('C++'), ensureHighlighter('cpp')])).toEqual([true, true]);
  expect(load).toHaveBeenCalledOnce();
  for (const language of ['cpp', 'c++', 'glsl', 'regexp', 'c']) expect(isHighlighterReady(language)).toBe(true);
  const text = 'void main() {}';
  expect(highlightTokens(text, 'cpp')?.[0].map(t => t.content).join('')).toBe(text);
}, 30_000);
