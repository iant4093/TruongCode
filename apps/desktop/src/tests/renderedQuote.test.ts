import { expect, it } from 'vitest';
import { capQuoteText } from '../lib/messageQuotes';
import { containsRenderedQuote } from '../lib/renderedQuote';

it('matches an excerpt inside a single paragraph with inline formatting and explicit link labels', () => {
  const body = 'Overview\n\nRead **the _new_ [Source](Sample.txt "Hint")** and ~~old~~ \x60code\x60 now.';
  for (const quote of ['Read the new Source', 'new Source and old', 'old code now.']) {
    expect(containsRenderedQuote(body, quote)).toBe(true);
  }
  for (const quote of ['Hint', 'Sample.txt', 'new Source code', 'Overview Read the', 'Read the Source']) {
    expect(containsRenderedQuote(body, quote)).toBe(false);
  }
});

it('preserves visible spacing, hard breaks and Unicode caps', () => {
  expect(containsRenderedQuote('Check \\*this\\* now', 'Check *this* now')).toBe(true);
  expect(containsRenderedQuote('Read **this**\n  first', 'Read this first')).toBe(true);
  expect(containsRenderedQuote('Read **this**  \nfirst', 'Read this\nfirst')).toBe(true);
  expect(containsRenderedQuote('Read **this**  \nfirst', 'Read this first')).toBe(false);
  const text = '例🌲'.repeat(700);
  expect(containsRenderedQuote('Read **' + text + '**', capQuoteText('Read ' + text))).toBe(true);
});

it('omits markup, destinations, media, code blocks, formulas, chips and non-prose', () => {
  for (const source of [
    '# See **this**', '> See **this**', '- See **this**', '    See **this**', '<p>See **this**</p>',
    'See **this** <i>now</i>', 'See **this** ![cat](cat.png)', 'See **this** https://example.invalid/',
    '~~~markdown\nSee **this**\n~~~', 'See **this** $x$', 'See **this** &amp; that',
    'See **this** @session:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa', 'See **this** \\(x\\)',
  ]) expect(containsRenderedQuote(source, 'See this'), source).toBe(false);
  const link = 'See [label](https://example.invalid/private "Title")';
  expect(containsRenderedQuote(link, 'See label')).toBe(true);
  expect(containsRenderedQuote(link, 'private')).toBe(false);
  expect(containsRenderedQuote(link, 'Title')).toBe(false);
});

it('bounds source, paragraph and token work without authorizing an empty or clipped prefix', () => {
  expect(containsRenderedQuote('**Text**', '')).toBe(false);
  expect(containsRenderedQuote('See **this**\n\n' + 'x'.repeat(16384), 'See this')).toBe(false);
  expect(containsRenderedQuote('See **this**' + 'x'.repeat(4096), 'See this')).toBe(false);
  expect(containsRenderedQuote('See **this** ' + '*x* '.repeat(900), 'See this')).toBe(false);
});
