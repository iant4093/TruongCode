// @vitest-environment jsdom
import { act, createElement, Fragment } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileSource } from '../components/FileSource';
import { MarkdownView } from '../components/MarkdownView';
import { ReviewDiff } from '../components/ReviewDiff';
import { ensureHighlighter, highlightTokens, isHighlighterReady } from '../lib/highlight';
import { APPEARANCE_CHANGE_EVENT } from '../lib/preferences';
import { buildReviewHighlight } from '../lib/reviewHighlight';

const palettes = vi.hoisted(() => {
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  return { gate, release, midnight: vi.fn(), houston: vi.fn(), broken: true };
});
vi.mock('@shikijs/themes/houston', async (original) => {
  const theme = await original<typeof import('@shikijs/themes/houston')>();
  return {
    get default() {
      palettes.houston();
      if (palettes.broken) throw new Error('Palette unavailable');
      return theme.default;
    },
  };
});
vi.mock('@shikijs/themes/tokyo-night', async (original) => {
  palettes.midnight();
  await palettes.gate;
  return original<typeof import('@shikijs/themes/tokyo-night')>();
});

const content = 'fn main() {} // <script> & </script>';
const file = {
  path: 'src/main.rs', name: 'main.rs', dir: 'src', extension: 'rs', language: 'Rust',
  size: content.length, mtime_ms: 1, binary: false, truncated: false, content,
};
const diff = ['--- a/src/main.rs', '+++ b/src/main.rs', '@@ -1 +1 @@', '-old', '+' + content].join('\n');
const onCommentClick = vi.fn();
let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete document.documentElement.dataset.resolvedScheme;
  delete document.documentElement.dataset.themePreset;
  vi.unstubAllGlobals();
});

const render = (message = content) => act(async () => {
  root.render(createElement(Fragment, {},
    createElement(MarkdownView, { text: '~~~rs\n' + message + '\n~~~' }),
    createElement('section', { id: 'source' }, createElement(FileSource, { file })),
    createElement(ReviewDiff, { path: file.path, diff, threads: [], showComments: false, onCommentClick }),
  ));
});
function verify(theme: string | null, state: 'loading' | 'unavailable' | 'shiki', message = content) {
  const code = theme ? '.md-code-shiki .shiki.' + theme + ' code' : '.md-code-plain code';
  expect(host.querySelector(code)?.textContent).toBe(message);
  expect(host.querySelector('#source code')?.textContent).toBe(content);
  expect(!!host.querySelector('#source .diff-token')).toBe(!!theme);
  expect(host.querySelector('[data-review-highlight]')?.getAttribute('data-review-highlight')).toBe(state);
  expect(host.querySelector('script')).toBeNull();
  expect(onCommentClick).not.toHaveBeenCalled();
}

it('shares the active load, preserves plain text and refreshes mounted code on a later successful request', async () => {
  await render();
  await act(async () => { await vi.dynamicImportSettled(); });
  verify(null, 'unavailable');
  expect(palettes.houston).toHaveBeenCalledOnce();
  expect(isHighlighterReady('rs')).toBe(false);
  expect(highlightTokens(content, 'rs')).toBeNull();
  expect(buildReviewHighlight(diff, file.path)).toBeNull();
  const latest = content + ' more';
  await render(latest);
  verify(null, 'unavailable', latest);
  expect(palettes.houston).toHaveBeenCalledOnce();

  palettes.broken = false;
  await act(async () => {
    expect(await Promise.all(['rust', 'rs'].map(ensureHighlighter))).toEqual([true, true]);
  });
  verify('houston', 'shiki', latest);
  expect(palettes.houston).toHaveBeenCalledTimes(2);
  expect(isHighlighterReady('rust', 'github-dark')).toBe(false);
  expect(buildReviewHighlight(diff, file.path, { theme: 'github-dark' })).toBeNull();
  expect(await ensureHighlighter('rust')).toBe(true);
  expect(palettes.houston).toHaveBeenCalledTimes(2);
});

it('loads light syntax while the requested dark preset is pending and ignores its late completion', async () => {
  document.documentElement.dataset.themePreset = 'midnight';
  try {
    await render();
    await vi.waitFor(() => expect(palettes.midnight).toHaveBeenCalledOnce());
    verify(null, 'loading');
    await act(async () => {
      document.documentElement.dataset.resolvedScheme = 'light';
      window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
    });
    await act(async () => { expect(await ensureHighlighter('rs')).toBe(true); });
    verify('github-light-high-contrast', 'shiki');
    expect(highlightTokens(content, 'rs', 'tokyo-night')).toBeNull();
    const light = host.querySelector('#source code')?.innerHTML;

    await act(async () => {
      palettes.release();
      await vi.dynamicImportSettled();
    });
    verify('github-light-high-contrast', 'shiki');
    expect(host.querySelector('#source code')?.innerHTML).toBe(light);
    expect(buildReviewHighlight(diff, file.path, { theme: 'tokyo-night' })).not.toBeNull();
    act(() => {
      document.documentElement.dataset.resolvedScheme = 'dark';
      window.dispatchEvent(new Event(APPEARANCE_CHANGE_EVENT));
    });
    verify('tokyo-night', 'shiki');
    expect(host.querySelector('#source code')?.innerHTML).not.toBe(light);
    expect(palettes.midnight).toHaveBeenCalledOnce();
  } finally {
    palettes.release();
  }
});
