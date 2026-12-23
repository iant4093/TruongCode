// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { createTranscriptScanner, FIND_PREVIEW_LIMIT } from '../lib/findDom';
import { bindSessionChip } from '../lib/sessionChip';
import { sessionLinkLabel } from '../lib/sessionMentions';
import { SESSION_ID, SESSION_ID_2 } from './fixtures';

const token = { id: SESSION_ID, raw: '@session:' + SESSION_ID };
const title = 'Café Straße';
const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
let root: HTMLElement;
let owner: HTMLElement;
const scan = (needle = 'cafe') => createTranscriptScanner(needle)(root, root, 0, true);

function chip(label = title) {
  const button = document.createElement('button');
  button.className = 'session-link turn-session-link';
  button.dataset.sessionId = token.id;
  button.dataset.sessionRaw = token.raw;
  const span = document.createElement('span');
  span.className = 'session-link-label';
  span.textContent = label;
  span.getBoundingClientRect = vi.fn(() => new DOMRect(0, 0, 120, 18));
  button.append(span);
  owner.append(button);
  const release = bindSessionChip(button, token, label);
  return { button, span, release };
}

beforeEach(() => {
  root = document.createElement('div');
  owner = document.createElement('div');
  owner.className = 'turn-bubble';
  root.append(owner);
  document.body.append(root);
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true, value: () => new DOMRect(1, 1, 118, 16),
  });
});
afterEach(() => {
  root.remove();
  if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
  else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
});

it('measures only matching titles and keeps a hard boundary around each chip', () => {
  owner.append('before ');
  const { span } = chip();
  owner.append(' after');
  expect(scan('before Café').total).toBe(0);
  expect(scan('Straße after').total).toBe(0);
  expect(span.getBoundingClientRect).not.toHaveBeenCalled();
  expect(scan('cafe strasse').previews).toEqual([
    { source: 'Prompt', index: 0, before: '', match: title, after: '' },
  ]);
  expect(span.getBoundingClientRect).toHaveBeenCalledOnce();
});

it('does not treat short fallback labels, UUIDs, tokens or cloned markup as searchable titles', () => {
  for (const label of [sessionLinkLabel(token.id), token.raw, SESSION_ID_2, 'session ' + SESSION_ID]) {
    chip(label);
    expect(scan(label).total).toBe(0);
  }
  const { button, release } = chip();
  const clone = button.cloneNode(true) as HTMLButtonElement;
  clone.firstElementChild!.getBoundingClientRect = () => new DOMRect(0, 0, 120, 18);
  owner.append(clone);
  expect(scan().total).toBe(1);
  release?.();
  expect(scan().total).toBe(0);
});

it('drops matches for concealed, clipped, disabled, altered or relocated titles', () => {
  const { button, span } = chip();
  const text = span.firstChild as Text;
  for (const [el, attribute, value] of [
    [button, 'disabled', ''], [owner, 'inert', ''], [owner, 'hidden', ''], [owner, 'style', 'opacity: 0'],
    [span, 'aria-hidden', 'true'], [span, 'style', 'display: none'], [button, 'style', 'visibility:hidden'],
    [button, 'data-session-id', SESSION_ID_2], [button, 'data-session-raw', '@session:' + SESSION_ID_2],
    [span, 'class', 'session-link-label sr-only'],
  ] as const) {
    const prior = el.getAttribute(attribute);
    el.setAttribute(attribute, value);
    expect(scan().total, attribute).toBe(0);
    if (prior === null) el.removeAttribute(attribute);
    else el.setAttribute(attribute, prior);
    expect(scan().total).toBe(1);
  }
  vi.mocked(span.getBoundingClientRect).mockReturnValueOnce(new DOMRect(0, 0, 80, 18));
  expect(scan().total).toBe(0);
  text.data = 'Café substitution';
  expect(scan().total).toBe(0);
  text.data = title;
  span.replaceChildren(text.cloneNode(true));
  expect(scan().total).toBe(0);
  span.replaceChildren(text, document.createElement('span'));
  expect(scan().total).toBe(0);
  span.replaceChildren(text);
  expect(scan().total).toBe(1);
  const other = document.createElement('div');
  other.className = 'turn-bubble';
  root.append(other);
  other.append(button);
  expect(scan().total).toBe(0);
});

it('rejects a stale lazy preview even before the next scan', () => {
  for (let i = 0; i < FIND_PREVIEW_LIMIT; i++) chip();
  const { release } = chip();
  const result = scan();
  expect(result.total).toBe(FIND_PREVIEW_LIMIT + 1);
  expect(result.previewPage?.(FIND_PREVIEW_LIMIT)).toHaveLength(1);
  release?.();
  expect(result.previewPage?.(FIND_PREVIEW_LIMIT)).toEqual([]);
});
