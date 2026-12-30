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

it('limits both reduced motion overrides to elements and moving pseudo-elements', () => {
  const theme = readFileSync(new URL('../styles/theme.css', import.meta.url), 'utf8')
    .replace(/\/\*[\s\S]*?\*\//g, '');
  const rules = [...(theme + css).matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .map(([, selectors, body]) => ({
      selectors: selectors.split(',').map(selector => selector.trim()),
      declarations: body.split(';').map(line => line.trim()),
    }));
  // Discover new effects in either stylesheet so additions also have to
  // opt into the override. Ignore rules that only disable motion.
  const moving = new Set<string>();
  for (const { selectors, declarations } of rules) {
    const pseudo = selectors.filter(selector => /:(before|after)\b/.test(selector));
    if (!pseudo.length) continue;
    const moves = declarations.some(line => {
      const [name, value] = line.replace(/\s*!important$/, '').split(':').map(part => part.trim());
      return (/^(animation|transition)(-|$)/.test(name) && value !== 'none')
        || (name === 'scroll-behavior' && value !== 'auto');
    });
    if (moves) pseudo.forEach(selector => moving.add(selector));
  }
  expect(moving.has('.toggle-switch::after')).toBe(true);
  expect(moving.has('.brand-wordmark-text::after')).toBe(true);
  for (const mode of ['on', 'system']) {
    const scope = `html[data-reduce-motion='${mode}'] `;
    const rule = rules.find(({ selectors }) => selectors.includes(scope + '*'));
    expect(rule?.selectors.slice().sort()).toEqual(['*', ...moving].map(s => scope + s).sort());
    expect(rule?.declarations).toEqual(expect.arrayContaining([
      'animation: none !important', 'transition: none !important', 'scroll-behavior: auto !important',
    ]));
  }
  expect(css).not.toMatch(/html\[data-reduce-motion=[^\]]+\]\s+\*?::?(before|after)\b/);
  expect(css).toMatch(/@media\s*\(prefers-reduced-motion:\s*reduce\)\s*\{\s*html\[data-reduce-motion='system'\] \*/);
});
