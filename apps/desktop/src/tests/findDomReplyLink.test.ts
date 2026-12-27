// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { createTranscriptScanner } from '../lib/findDom';

const source = 'A [long **Café** `check`](https://example.invalid/private-route "concealed title") passed.';
let host: HTMLDivElement;
let root: Root;
const open = vi.fn();
const render = (text = source, id = 'reply') => act(() => {
  root.render(createElement(StrictMode, {}, createElement(MarkdownView, {
    text, findMessageId: id, navigation: { workspace: '/workspace', sessionId: 'chat', open },
  })));
});
const link = () => host.querySelector<HTMLButtonElement>('button.md-reply-link')!;
const scan = (text: string) => createTranscriptScanner(text)(host, host, 0, true);

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  open.mockClear();
  host = document.createElement('div');
  host.className = 'turn-feed';
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()!.removeAllRanges();
  host.remove();
  vi.unstubAllGlobals();
});

it('matches the displayed caption across emphasis and inline code without exposing the destination', () => {
  render();
  const button = link();
  expect(button.title).toContain('private-route');
  const code = button.querySelector('code')!.firstChild!;
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(code, 5, code, 1);
  const before = button.outerHTML;
  const found = createTranscriptScanner('long café check')(host, host, 0, true, 'refresh', 'reply', { anchor: false });
  expect(found.targetIndex).toBe(0);
  expect(found.point?.node).toBe(button.firstChild);
  expect(found.end?.node).toBe(code);
  expect(found.end?.offset).toBe(5);
  expect(found.previews).toEqual([
    { index: 0, source: 'Reply', before: 'A ', match: 'long Café check', after: ' passed.' },
  ]);
  expect(scan('a long cafe check passed').total).toBe(1);
  for (const hidden of ['example.invalid', 'private-route', 'concealed title', 'https']) expect(scan(hidden).total).toBe(0);
  expect(selection.anchorNode).toBe(code);
  expect(selection.anchorOffset).toBe(5);
  expect(selection.focusOffset).toBe(1);
  expect(button.outerHTML).toBe(before);
  expect(open).not.toHaveBeenCalled();
  selection.removeAllRanges();
  button.click();
  expect(open).toHaveBeenCalledExactlyOnceWith({ kind: 'external', url: button.title }, button);
});

it('refreshes equivalent and replaced captions without stale matches or hidden file names', () => {
  const find = createTranscriptScanner('read');
  const count = () => find(host, host, 0, true);
  render('[Read](hidden-file.md)');
  const original = link();
  expect(count().total).toBe(1);
  render('[Read](hidden-file.md)');
  expect(count().total).toBe(1);
  render('[Read](private-name.md) then [read](https://example.invalid/private-route).');
  expect(original.isConnected).toBe(false);
  expect(count().total).toBe(2);
  expect(scan('read then read').total).toBe(1);
  expect(scan('private').total).toBe(0);
  expect(scan('hidden-file').total).toBe(0);
  render('[Replacement](private-name.md)', 'other');
  expect(count().total).toBe(0);
  expect(scan('replacement').total).toBe(1);
  expect(open).not.toHaveBeenCalled();
});

it('rejects forged, moved, retired, obscured and altered controls and keeps captions out of unrelated previews', () => {
  render();
  const button = link();
  const parent = button.parentElement!;
  const emphasis = button.querySelector('strong')!;
  const clone = button.cloneNode(true);
  parent.append(clone);
  expect(scan('Café').total).toBe(1);
  for (const [el, key, value] of [
    [button, 'disabled', ''], [button, 'hidden', ''], [button, 'aria-hidden', 'true'],
    [parent, 'inert', ''], [button, 'style', 'opacity:0'], [parent, 'style', 'display:none'],
    [button, 'class', 'md-reply-link sr-only'], [emphasis, 'aria-hidden', 'true'],
    [emphasis, 'style', 'visibility:hidden'], [emphasis, 'style', 'opacity:0'], [emphasis, 'class', 'sr-only'],
  ] as const) {
    const old = el.getAttribute(key);
    el.setAttribute(key, value);
    expect(scan('Café').total, key).toBe(0);
    expect(JSON.stringify(scan('passed').previews)).not.toContain('Café');
    if (old == null) el.removeAttribute(key);
    else el.setAttribute(key, old);
  }
  expect(scan('Café').total).toBe(1);
  emphasis.textContent = 'Fake caption';
  expect(scan('Fake caption').total).toBe(0);
  emphasis.textContent = 'Café';
  host.append(button);
  expect(scan('Café').total).toBe(0);
  parent.append(button);
  render('After replacement.');
  host.append(parent);
  expect(scan('Café').total).toBe(0);
  expect(open).not.toHaveBeenCalled();
});

it('never includes nested image descriptions or arbitrary control labels', () => {
  render('[Read ![private alt](https://example.invalid/pixel) now](https://example.invalid/hidden)');
  expect(link()).toBeTruthy();
  expect(scan('read').total).toBe(1);
  expect(scan('private alt').total).toBe(0);
  expect(scan('read  now').total).toBe(0);
  const button = document.createElement('button');
  button.className = 'md-reply-link';
  button.dataset.replyLink = 'secret.md';
  button.textContent = 'Synthetic action';
  link().after(button);
  expect(scan('synthetic').total).toBe(0);
  expect(scan('secret').total).toBe(0);
});
