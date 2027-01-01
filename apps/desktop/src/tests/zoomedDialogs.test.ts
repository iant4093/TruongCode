import { expect, it } from 'vitest';
const { readFileSync } = await import('node:fs' as string) as {
  readFileSync(path: URL, encoding: 'utf8'): string;
};
const css = readFileSync(new URL('../styles/workbench.css', import.meta.url), 'utf8');

// With CSS zoom the visible area is the scaled backdrop. At 120%, a
// 100vh-based panel can put the entire confirmation row beyond that area.
const panels = [
  '.permission-dialog', '.terminal-paste-dialog', '.move-session-dialog', '.secret-prompt-dialog',
  '.permission-replace', '.settings-import-dialog', '.workspace-access-dialog',
  '.tab-snooze-dialog', '.project-name-dialog', '.tab-section-dialog',
  '.palette-panel', '.palette-panel.reference-picker', '.quick-open-panel',
  '.confirm-dialog:is(.side-question, .goal-dialog)',
  ...[
    'rewind-dialog', 'session-jobs', 'artifact-library', 'mcp-dialog',
    'context-usage-dialog', 'workspace-stats', 'conversation-import',
    'diagnostics-dialog', 'mcp-import-dialog', 'commands-dialog', 'fork-review',
    'worker-activity',
  ].map((name) => '.confirm-dialog.' + name),
];

// Keep the original declarations, including fallbacks that CSSOM would
// collapse. Only complete selectors count. A compound ending in the same
// class can legitimately use a different zoom calculation.
const rootBackdrop = 'html[data-zoom] #root > .modal-backdrop';

function panelRules(source: string) {
  const rules = new Map<string, string[]>();
  // Ignore braces and commas inside comments, quoted text and escapes.
  const layout = source.replace(/\/\*[\s\S]*?\*\/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\\./g,
    (token) => token.startsWith('/*') ? '' : '""');
  // Declaration blocks are leaves even inside @media and @supports.
  for (const [, selectors, body] of layout.matchAll(/([^;{}]+)\{([^{}]*)\}/g)) {
    let depth = 0;
    let start = 0;
    for (let i = 0; i <= selectors.length; i++) {
      const char = selectors[i];
      if (char === '(' || char === '[') depth++;
      if (char === ')' || char === ']') depth--;
      // A comma inside :is(...) belongs to the selector.
      if (depth || (char !== ',' && i !== selectors.length)) continue;
      const selector = selectors.slice(start, i).trim();
      start = i + 1;
      if (panels.includes(selector) || selector.startsWith(rootBackdrop)) {
        const entries = rules.get(selector) ?? [];
        entries.push(body.trim());
        rules.set(selector, entries);
      }
    }
  }
  return rules;
}

const rules = panelRules(css);

it('scales standalone reviews once and keeps the covering backdrop in window coordinates', () => {
  const scaled = [...rules].filter(([, body]) => body.some(rule => /zoom:\s*var\(--ui-zoom/.test(rule)))
    .map(([selector]) => selector);
  expect(scaled).not.toContain(rootBackdrop);
  const panels = scaled.filter(selector => selector.startsWith(rootBackdrop + ' > :is('))
    .flatMap(selector => selector.slice(rootBackdrop.length + ' > :is('.length, -1).split(',').map(name => name.trim()));
  for (const name of ['.goal-dialog', '.workspace-stats', '.context-usage-dialog', '.diagnostics-dialog', '.workspace-access-dialog']) {
    expect(panels.filter(panel => panel === name)).toHaveLength(1);
  }
  expect(rules.get('.workspace-access-dialog')?.join('\n')).toMatch(/width:\s*min\(440px,\s*calc\(100% - 32px\)\)/);
});

it('reserves focus space for the pinned action row in command and agent editors', () => {
  const panel = /\.commands-editor\s*\{([^}]*)\}/.exec(css)?.[1];
  expect(panel).toMatch(/scroll-padding-block:\s*10px 64px/);
  const actions = /\.commands-dialog-actions\s*\{([^}]*)\}/.exec(css)?.[1];
  expect(actions).toMatch(/position:\s*sticky/);
});

it('keeps Settings storage details in the scrollable form above the action row', () => {
  expect(rules.get('.confirm-dialog.commands-dialog')?.join('\n')).toMatch(/overflow-y:\s*auto/);
  const actions = /\.secrets-dialog \.commands-dialog-actions\s*\{([^}]*)\}/.exec(css)?.[1];
  expect(actions).toMatch(/position:\s*static/);
  const buttons = /\.secrets-dialog \.commands-dialog-actions button\s*\{([^}]*)\}/.exec(css)?.[1];
  expect(buttons).toMatch(/scroll-margin-block:\s*6rem 20px/);
  const captions = /\.secrets-dialog \.secrets-caption-field\s*\{([^}]*)\}/.exec(css)?.[1];
  expect(captions).toMatch(/grid-template-columns:\s*max-content minmax\(0, 1fr\)/);
  const range = /@media \(min-width: (\d+)px\) and \(max-height: (\d+)px\)\s*\{\s*\.confirm-dialog\.commands-dialog\.secrets-dialog/.exec(css);
  expect(Number(range?.[1])).toBeLessThanOrEqual(740);
  expect(Number(range?.[2])).toBeGreaterThanOrEqual(620);
});

it('keeps the masked request scrollable and makes room for the warning below its actions', () => {
  const panel = rules.get('.secret-prompt-dialog')?.join('\n');
  expect(panel).toMatch(/overflow-y:\s*auto/);
  const actions = /\.secret-prompt-actions\s+button\s*\{([^}]*)\}/.exec(css)?.[1];
  expect(actions).toMatch(/scroll-margin-block-end:\s*6rem/);
});

it.each(panels)('constrains %s to the scaled window', (panel) => {
  const declarations = rules.get(panel) ?? [];
  expect(declarations.length).toBeGreaterThan(0);
  const body = declarations.join(';\n');
  expect(body).toMatch(/(?:^|;)\s*(?:max-)?height\s*:[^;]*100%/i);
  expect(body).not.toMatch(/(?:width|height)\s*:[^;]*100d?v[wh]/i);
});

it('checks exact panel selectors across grouped and nested rules without absorbing suffix matches', () => {
  const blocks = panelRules([
    '/* .palette-panel { height: 100vh } */',
    '.workspace-context-review.palette-panel { height: 100vh }',
    '.other .palette-panel { width: 100dvw }',
    '.other::after { content: "}.palette-panel { height: 100vh }"; }',
    '.palette-panel, .quick-open-panel { width: 620px }',
    '@media (max-height: 470px) { @supports (display: grid) {',
    '.quick-open-panel { max-height: 100%; }',
    '.confirm-dialog:is(.side-question, .goal-dialog), .palette-panel { height: 100vh; height: 100% }',
    '} }',
  ].join('\n'));
  expect(blocks.get('.quick-open-panel')).toEqual(['width: 620px', 'max-height: 100%;']);
  expect(blocks.get('.palette-panel')).toEqual(['width: 620px', 'height: 100vh; height: 100%']);
  expect(blocks.get('.confirm-dialog:is(.side-question, .goal-dialog)')).toEqual(['height: 100vh; height: 100%']);
});
