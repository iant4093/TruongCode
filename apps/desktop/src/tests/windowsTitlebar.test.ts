// @vitest-environment jsdom
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { CaptionButtons } from '../components/WindowControls';

const sheet = document.createElement('style');
beforeAll(async () => {
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  sheet.textContent = ['theme', 'workbench']
    .map(name => readFileSync(resolve(expect.getState().testPath!, `../../styles/${name}.css`), 'utf8'))
    .join('\n');
  document.head.append(sheet);
});
afterAll(() => sheet.remove());

it.each([
  ['app-window-frame windows-caption', 'windows-captions-layer', '32px'],
  ['display-settings-window', 'display-titlebar windows-captions-layer', '51px'],
  ['chat-window', 'display-titlebar windows-captions-layer', '34px'],
])('stretches every Windows control inside %s without resizing its title bar', (frame, layer, height) => {
  const shell = document.createElement('div');
  shell.className = frame;
  const titlebar = document.createElement('header');
  titlebar.className = layer;
  const noop = () => {};
  titlebar.innerHTML = renderToStaticMarkup(createElement(CaptionButtons, {
    maximized: false, onClose: noop, onToggle: noop, onMinimize: noop,
  }));
  shell.append(titlebar);
  document.body.append(shell);
  try {
    expect(getComputedStyle(titlebar).height).toBe(height);
    const group = titlebar.querySelector('.caption-buttons')!;
    expect(getComputedStyle(group).alignSelf).toBe('stretch');
    expect(getComputedStyle(group).display).toBe('flex');
    const controls = group.querySelectorAll('button');
    expect(controls).toHaveLength(3);
    for (const control of controls) {
      const style = getComputedStyle(control);
      expect(style.height).toBe('auto');
      expect(style.minHeight).toBe('32px');
      expect(style.width).toBe('46px');
      expect(style.pointerEvents).not.toBe('none');
      control.focus();
      expect(document.activeElement).toBe(control);
    }
  } finally {
    shell.remove();
  }
});
