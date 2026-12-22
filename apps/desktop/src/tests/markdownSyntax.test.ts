import { expect, it } from 'vitest';
import { ensureHighlighter, pageTokenizer, SHIKI_THEME } from '../lib/highlight';
import { markdownSyntaxBudget } from '../lib/markdownSyntax';

it('bounds oversized, minified and numerous fences without charging skipped blocks to a later snippet', () => {
  const plan = markdownSyntaxBudget();
  expect(plan('x'.repeat(96 * 1024 + 1))).toBe('plain');
  expect(plan('a'.repeat(2_001))).toBe('plain');
  expect(plan('\n'.repeat(2_000))).toBe('plain');
  expect(plan('  ')).toBe('inline');
  const limit = Array.from({ length: 2_000 }, () => '🦀\t  ').join('\n');
  const parts = plan(limit);
  expect(Array.isArray(parts) && parts.join('\n')).toBe(limit);
  expect(plan('x'.repeat(501))).toBe('plain');
  expect(plan('let next = 42;')).toBe('inline');
});

it('limits synchronous token trees and bounds the number of staged fences per Markdown view', () => {
  const plan = markdownSyntaxBudget();
  for (let i = 0; i < 16; i++) expect(plan('fn demo() {}')).toBe('inline');
  for (let i = 0; i < 128; i++) expect(plan('fn demo() {}')).toEqual(['fn demo() {}']);
  expect(plan('fn demo() {}')).toBe('plain');
  expect(markdownSyntaxBudget()('fn demo() {}')).toBe('inline');
  const chars = markdownSyntaxBudget();
  const full = Array.from({ length: 8 }, () => 'a'.repeat(500)).join('\n');
  expect(chars(full)).toBe('inline');
  expect(chars('a'.repeat(100))).toEqual(['a'.repeat(100)]);
});

it('splits on whole lines with exact blank, final and astral characters at page boundaries', () => {
  const long = '😀'.repeat(1_000);
  const source = [long, ...new Array(32).fill(''), long, 'λ', long, '', ''].join('\n');
  const plan = markdownSyntaxBudget()(source);
  if (!Array.isArray(plan)) throw new Error('expected staged code');
  expect(plan.join('\n')).toBe(source);
  for (const part of plan) {
    expect(part.length).toBeLessThanOrEqual(2_048);
    expect(part.split('\n').length).toBeLessThanOrEqual(16);
  }
});

it('carries multiline grammar state through a group boundary without leaking into a different block', async () => {
  expect(await ensureHighlighter('rs')).toBe(true);
  const first = pageTokenizer('rs', SHIKI_THEME);
  const second = pageTokenizer('rust', SHIKI_THEME);
  const comment = first('/* start')?.tokens[0]?.[0]?.color;
  expect(comment).toBeTruthy();
  const continuation = first('let n = "🦀";\n*/')?.tokens[0] ?? [];
  expect(continuation[0]?.color).toBe(comment);
  expect(continuation.map((token) => token.content).join('')).toBe('let n = "🦀";');
  const ordinary = second('let n = "🦀";')?.tokens[0]?.[0]?.color;
  expect(ordinary).toBeTruthy();
  expect(ordinary).not.toBe(comment);
  expect(first('let n = "🦀";')?.tokens[0]?.[0]?.color).toBe(ordinary);
  expect(pageTokenizer('unknown', SHIKI_THEME)('text')).toBeNull();
});
