import { expect, it } from 'vitest';
import type { BrowserControl } from '../contract';
import { browserPageQuote, browserReferenceOrigin } from '../lib/browser';
import { addMessageQuote, changeQuoteComment, composePromptWithQuotes } from '../lib/messageQuotes';

const owner: BrowserControl = {
  tab_id: 'tab_valid', url: 'https://example.test:8443/DEMO_PATH?token=DEMO_QUERY#DEMO_FRAGMENT',
  navigation: 9, sequence: 12, loading: false, page_open: true,
};
const reference = { tab_id: owner.tab_id, navigation: owner.navigation, origin: 'https://example.test:8443' };

it('keeps titles, paths, parameters, and fragments out of quote previews, comments and composed prompts', () => {
  const extra = { ...reference, title: 'DEMO_TITLE', url: owner.url };
  const draft = browserPageQuote(owner, extra)!;
  expect(draft).toEqual({
    role: 'browser', text: 'Page on https://example.test:8443\nBrowser tab tab_valid, navigation 9',
    detail: 'example.test', turnId: '', messageId: null,
  });
  const result = addMessageQuote([], draft, { id: 'q1' });
  expect(result.added).toBe(true);
  expect(addMessageQuote(result.quotes, draft, { id: 'q2' })).toMatchObject({ added: false, reason: 'duplicate' });
  let cards = changeQuoteComment(result.quotes, result.quotes[0], { type: 'open' });
  cards = changeQuoteComment(cards, cards[0], { type: 'edit', text: 'Inspect the navigation bar.' });
  cards = changeQuoteComment(cards, cards[0], { type: 'save' });
  const composed = composePromptWithQuotes('Check the layout.', cards);
  expect(composed).toContain('> Browser tab tab_valid, navigation 9');
  expect(composed).toContain('Inspect the navigation bar.');
  expect(composed).toContain('Check the layout.');
  expect(composed).not.toContain('DEMO');
});

it('fails closed on unsupported origins, unsafe handles and replies for another document', () => {
  for (const url of ['https://user:private@example.test/path', 'about:blank', 'file:///DEMO', 'http://example.test/', ':3000']) {
    expect(browserReferenceOrigin({ ...owner, url })).toBeNull();
  }
  expect(browserReferenceOrigin({ ...owner, url: 'http://[::1]:3000/path' })).toBe('http://[::1]:3000');
  for (const invalid of [{ navigation: NaN }, { loading: true }, { tab_id: 'tab_a\nDEMO' }, { page_open: false }]) {
    expect(browserReferenceOrigin({ ...owner, ...invalid })).toBeNull();
  }
  for (const mismatched of [{ origin: reference.origin + '/DEMO' }, { tab_id: 'tab_other' }, { navigation: 10 }]) {
    expect(browserPageQuote(owner, { ...reference, ...mismatched })).toBeNull();
  }
});
