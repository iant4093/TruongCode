// @vitest-environment jsdom
import { expect, it } from 'vitest';

it('preserves template spacing and wrapping on workspace confirmations and sticky editor actions', async () => {
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  const style = document.createElement('style');
  style.textContent = ['theme', 'workbench'].map(name => {
    const css = readFileSync(resolve(expect.getState().testPath!, '../../styles/' + name + '.css'), 'utf8');
    return css.match(/^[^\n{}]*\.(?:confirm-actions|workspace-actions|commands-dialog-actions|mcp-import-actions)[^\n{}]*\{[^}]*\}/gm)?.join('\n');
  }).join('\n');
  const panel = document.createElement('div');
  const actions = document.createElement('div');
  panel.append(actions);
  document.head.append(style);
  document.body.append(panel);
  try {
    actions.className = 'confirm-actions';
    const gap = getComputedStyle(actions).gap;
    expect(parseFloat(gap)).toBeGreaterThan(1);
    for (const [dialog, extra] of [
      ['workspace-dialog', ''], ['delete-dialog', ''], ['delete-dialog rewind-dialog', ''],
      ['commands-dialog', 'commands-dialog-actions'], ['mcp-dialog', 'mcp-dialog-actions'],
      ['mcp-import-dialog', 'mcp-import-actions'],
    ]) {
      panel.className = 'confirm-dialog ' + dialog;
      actions.className = 'confirm-actions workspace-actions ' + extra;
      const rule = getComputedStyle(actions);
      expect(rule.display, dialog).toBe('flex');
      expect(rule.gap, dialog).toBe(gap);
      expect(rule.justifyContent, dialog).toBe('flex-end');
      expect(rule.flexWrap, dialog).toBe('wrap');
      expect(parseFloat(rule.borderLeftWidth) || 0, dialog).toBe(0);
      if (dialog === 'commands-dialog') expect(rule.position).toBe('sticky');
    }
  } finally {
    panel.remove();
    style.remove();
  }
});
