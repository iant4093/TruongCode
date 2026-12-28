import { expect, it } from 'vitest';

const { readFileSync } = await import('node:fs' as string) as {
  readFileSync(path: URL, encoding: 'utf8'): string;
};
const css = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8')
  .replace(/\/\*[\s\S]*?\*\//g, '');

it('does not combine ancestor :has() with an unrestricted negative child selector', () => {
  // Blink shares the invalidation set between :has() selectors. One such
  // rule anywhere can restyle the transcript on every textarea edit, even
  // when the component which owns the rule isn't mounted.
  const broad = /:has\([^{}]*?\)(?:[^{}]*?\{[^{}]*?&)?[^{}]*?>\s*:not\(/g;
  expect(css.match(broad) ?? []).toEqual([]);
});
