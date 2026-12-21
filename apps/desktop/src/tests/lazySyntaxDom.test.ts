// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { bundledLanguage, ensureHighlighter, highlightCode, isHighlighterReady } from '../lib/highlight';

const grammar = vi.hoisted(() => {
  let finish!: () => void;
  const gate = new Promise<void>((resolve) => { finish = resolve; });
  return { gate, finish, rust: vi.fn(), cpp: vi.fn() };
});
vi.mock('@shikijs/langs/rust', async (original) => {
  grammar.rust();
  await grammar.gate;
  return original<typeof import('@shikijs/langs/rust')>();
});
vi.mock('@shikijs/langs/cpp', () => {
  grammar.cpp();
  throw new Error('Missing local grammar');
});

afterEach(() => { vi.unstubAllGlobals(); });

it('skips prose, shares a streaming fence load and isolates a broken grammar from the other blocks', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const container = document.createElement('div');
  const root = createRoot(container);
  const show = (text: string) => act(async () => root.render(createElement(MarkdownView, { text })));
  try {
    await show('Inline `rust` and a filepath.rs\n\n~~~text\nplain\n~~~\n\n~~~unknown\n<script>\n~~~');
    await vi.dynamicImportSettled();
    expect(isHighlighterReady()).toBe(false);
    expect(grammar.rust).not.toHaveBeenCalled();
    expect(grammar.cpp).not.toHaveBeenCalled();
    expect(container.querySelector('script')).toBeNull();

    await show('~~~rs\nfn first() {');
    await vi.waitFor(() => expect(grammar.rust).toHaveBeenCalledOnce());
    expect(container.querySelector('.md-code-plain code')?.textContent).toBe('fn first() {');
    await show('~~~rust\nfn latest() {}\n~~~\n\n~~~c++\n<script>\n~~~');
    await act(async () => {
      grammar.finish();
      await vi.dynamicImportSettled();
    });
    expect(grammar.rust).toHaveBeenCalledOnce();
    expect(grammar.cpp).toHaveBeenCalledOnce();
    expect(isHighlighterReady('rs')).toBe(true);
    expect(isHighlighterReady('cpp')).toBe(false);
    expect(isHighlighterReady('typescript')).toBe(false);
    expect(container.querySelector('.md-code-shiki code')?.textContent).toBe('fn latest() {}');
    expect(container.querySelector('.md-code-plain code')?.textContent).toBe('<script>');
    expect(container.querySelector('script')).toBeNull();
  } finally {
    grammar.finish();
    act(() => root.unmount());
  }
});

it('keeps imports on the packaged allowlist and shares aliases and embedded languages', async () => {
  for (const raw of ['../../other', 'prototype', 'constructor', '__proto__', '', 'plain', 'console']) {
    expect(bundledLanguage(raw)).toBeNull();
    expect(await ensureHighlighter(raw)).toBe(false);
  }
  expect(bundledLanguage('{.mts} title="entry"')).toBe('typescript');
  expect(bundledLanguage('shellscript')).toBe('bash');
  expect(bundledLanguage('C++')).toBe('cpp');
  expect(await Promise.all(['html', 'mjs', 'css', 'scss'].map(ensureHighlighter))).toEqual([true, true, true, true]);
  expect(highlightCode('let x = 3', 'js')).toContain('class="shiki');
  const source = document.createElement('template');
  source.innerHTML = highlightCode('<a>', 'html')!;
  expect(source.content.querySelector('a')).toBeNull();
  expect(source.content.querySelector('code')?.textContent).toBe('<a>');
});
