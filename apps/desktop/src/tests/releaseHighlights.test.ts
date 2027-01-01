import { afterEach, expect, it, vi } from 'vitest';
import { installedHighlights, readHighlights } from '../lib/releaseHighlights';
import { paletteSettings } from '../lib/settingsSearch';

const version = '1.2.3';
const encode = (value: unknown) =>
  btoa(String.fromCharCode(...new TextEncoder().encode(JSON.stringify(value))));
const items = ['Handle wide paths on Windows', 'Restore tab position ✨'];
const record = encode({ version, items });
afterEach(() => vi.unstubAllEnvs());

it('reads the installed release only and keeps local and prerelease builds quiet', () => {
  expect(readHighlights(version, record)).toEqual({ version, items });
  for (const other of [null, '', '1.2.4', '1.2', '1.2.3-rc1', 'v1.2.3', '1.02.3', '1.2.3+next', '1.2.3\n']) {
    expect(readHighlights(other, record)).toBeNull();
    expect(readHighlights(version, encode({ version: other, items }))).toBeNull();
    const same = readHighlights(other, encode({ version: other, items }));
    if (other === '1.2.4') expect(same).toEqual({ version: other, items });
    else expect(same).toBeNull();
  }
  vi.stubEnv('VITE_TRUONGCODE_INSTALLED', record);
  vi.stubEnv('PROD', false);
  expect(installedHighlights(version)).toBeNull();
  vi.stubEnv('PROD', true);
  expect(installedHighlights(version)).toEqual({ version, items });
  expect(installedHighlights('0.1.0')).toBeNull();
});

it('rejects malformed packaging, unsafe labels and oversized notes without partial output', () => {
  for (const raw of [null, undefined, {}, '', '!', 'YQ==', record + '\n', 'A'.repeat(11265),
    btoa('{"version":"1.2.3","items":["\xff"]}'), encode(null), encode([1]), encode({ version })]) {
    expect(readHighlights(version, raw)).toBeNull();
  }
  for (const invalid of [[], 2, null, ['x', 'x'], ['a', 9], ['x', ''], [' a'], ['end '], ['x\nx'],
    ['a\u001bc'], ['\u061c'], ['\u2067'], ['\ud800'], ['\u202aabc'], ['🗂'.repeat(201)],
    Array.from({ length: 61 }, (_, i) => String(i)),
    Array.from({ length: 60 }, (_, i) => i + 'x'.repeat(139))]) {
    expect(readHighlights(version, encode({ version, items: invalid }))).toBeNull();
  }
});

it('allows bounded Unicode and routes release notes searches to About', () => {
  const titles = ['📁'.repeat(200)];
  expect(readHighlights(version, encode({ version, items: titles }))?.items).toEqual(titles);
  expect(paletteSettings('release notes')[0]?.tab).toBe('about');
  expect(paletteSettings('whats new')[0]?.tab).toBe('about');
});
