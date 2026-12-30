// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it } from 'vitest';
import { searchFile } from '../lib/fileSearch';
import { indexMarkdown } from '../lib/markdownFind';

let root: HTMLElement;
beforeEach(() => {
  root = document.createElement('div');
  document.body.append(root);
});
afterEach(() => root.remove());

function node<T extends keyof HTMLElementTagNameMap>(tag: T, text: string) {
  const element = document.createElement(tag);
  element.textContent = text;
  return element;
}

it('retains exact offsets through collapsed whitespace, graphemes and case expansions across formatting', () => {
  const paragraph = node('p', '  A   ');
  const middle = node('strong', ' Straße');
  const link = node('a', '  Cafe\u0301  ');
  link.href = '#unseen';
  paragraph.append(middle, link);
  root.append(paragraph);
  const index = indexMarkdown(root);
  expect(index.lines).toEqual(['A Straße Cafe\u0301']);
  const hit = searchFile(index.lines, 'strasse cafe').at(0)!;
  const range = index.range(hit)!;
  expect(range.toString()).toBe('Straße  Cafe\u0301');
  expect(range.startContainer).toBe(middle.firstChild);
  expect(range.endContainer).toBe(link.firstChild);
  expect(index.range({ ...hit, start: -1 })).toBeNull();
  expect(index.range({ ...hit, end: 1000 })).toBeNull();
  middle.firstChild!.nodeValue = 'Different';
  expect(index.range(hit)).toBeNull();
});

it('preserves literal inline code between two collapsed runs and maps every boundary', () => {
  const p = document.createElement('p');
  p.append('\t  A ', node('em', '\n  '), node('code', ' x  y '), '\tB   C  \n');
  root.append(p);
  const index = indexMarkdown(root);
  expect(index.lines).toEqual(['A  x  y  B C']);
  const raw = ['A', ' \n  ', ' ', 'x', ' ', ' ', 'y', ' ', '\t', 'B', '   ', 'C'];
  for (let i = 0; i < raw.length; i++) {
    const hit = { ...searchFile(index.lines, 'x').at(0)!, start: i, end: i + 1 };
    expect(index.range(hit)?.toString()).toBe(raw[i]);
  }
});

it('preserves code, excludes hidden labels and keeps explicit line breaks and cells separate', () => {
  const paragraph = node('p', 'left');
  paragraph.append(document.createElement('br'), 'right');
  const code = node('pre', '');
  code.append(node('span', 'let '), node('span', '  answer = 42;\n'));
  const muted = node('span', 'secret');
  muted.style.visibility = 'hidden';
  const label = node('span', 'language');
  label.className = 'md-code-head';
  const overlay = node('div', 'overlay');
  overlay.setAttribute('aria-hidden', 'true');
  const table = node('table', '');
  table.append(node('td', 'one'), node('td', 'two'));
  root.append(paragraph, muted, label, node('button', 'Copy'), code, overlay, table);
  const index = indexMarkdown(root);
  expect(index.lines).toEqual(['left', 'right', 'let   answer = 42;\n', 'one', 'two']);
  expect(index.range(searchFile(index.lines, 'let   answer').at(0)!)?.toString()).toBe('let   answer');
  expect(index.partial).toBe(false);
});

it('reuses visible lines only for the same document and never creates ranges against retired nodes', () => {
  root.append(node('p', 'hello'));
  const first = indexMarkdown(root);
  const hit = searchFile(first.lines, 'hello').at(0)!;
  root.replaceChildren(node('p', 'hello'));
  const second = indexMarkdown(root, first);
  expect(second.lines).toBe(first.lines);
  expect(first.range(hit)).toBeNull();
  expect(second.range(hit)?.toString()).toBe('hello');
  const replacement = node('div', 'hello');
  expect(indexMarkdown(replacement, second).lines).not.toBe(first.lines);
  root.remove();
  expect(second.range(hit)).toBeNull();
});

it('stops at a bounded amount of rendered text and reports a partial search', () => {
  root.append(node('p', 'before'), node('pre', 'a'.repeat(512 * 1024)), node('p', 'after'));
  const index = indexMarkdown(root);
  expect(index.partial).toBe(true);
  expect(index.lines).toEqual(['before']);
});
