import { describe, expect, it } from 'vitest';
import { EMPTY_BROWSER_STATE, type BrowserState } from '../contract';
import { browserSuggestions, sameSuggestion } from '../lib/browserSuggestions';

function state(...sites: string[]): BrowserState {
  return {
    ...EMPTY_BROWSER_STATE,
    sequence: 14, navigation: 0, active_tab_id: 'tab_0',
    tabs: ['https://example.test/current', ...sites].map((url, index) => ({
      id: 'tab_' + index, url, title: 'Private page title', zoom: 1, active: index === 0, page_open: true, loading: false,
    })),
  };
}

describe('browser address suggestions', () => {
  it('ranks exact, prefix and subdomain matches and only exposes canonical origins', () => {
    const page = state('https://docs.example.test/thing?token=private', 'https://example.tested/secret',
      'https://example.test:443/file#private', 'https://news.example.test:3000/', 'https://unrelated.invalid/example.test');
    expect(browserSuggestions(page, 'HTTPS://EXAMPLE.TEST')).toEqual([
      { tabId: 'tab_3', origin: 'https://example.test', position: 4, sequence: 14 },
      { tabId: 'tab_2', origin: 'https://example.tested', position: 3, sequence: 14 },
      { tabId: 'tab_1', origin: 'https://docs.example.test', position: 2, sequence: 14 },
      { tabId: 'tab_4', origin: 'https://news.example.test:3000', position: 5, sequence: 14 },
    ]);
    for (const value of ['private', 'token', 'secret', 'file', 'thing', 'title']) {
      expect(browserSuggestions(page, value)).toEqual([]);
    }
  });

  it('supports only explicit loopback ports for the port shorthand', () => {
    const page = state('http://127.0.0.1:30001/', 'http://localhost:3000/x', 'http://[::1]:3000/',
      'https://example.test:3000/', 'http://192.168.1.1:3000/');
    expect(browserSuggestions(page, ':3000').map((x) => x.origin))
      .toEqual(['http://localhost:3000', 'http://[::1]:3000', 'http://127.0.0.1:30001']);
    expect(browserSuggestions(page, 'http://[::1]:3').map((x) => x.origin)).toEqual(['http://[::1]:3000']);
    expect(browserSuggestions(page, 'https://localhost')).toEqual([]);
    expect(browserSuggestions(page, 'localhost:4000')).toEqual([]);
  });

  it('ignores non-host input, credentials, unsafe pages, unavailable documents and unsequenced state', () => {
    const valid = state('https://example.test/');
    for (const value of ['', 'e', 'https://', 'https://e', 'ex ample', ' example', 'ex\u202e', 'example/',
      'example?token', 'example#one', 'example\\file', 'ex%20', 'a@example', 'https://a:b@example', 'file://ex', ':99999']) {
      expect(browserSuggestions(valid, value)).toEqual([]);
    }
    const unsafe = state('http://example.test/', 'https://a:b@example.test/', 'https://@example.test/',
      'file:///example.test', 'about:blank', 'https://example.test\\@bad/', 'https://example.test/\n');
    expect(browserSuggestions(unsafe, 'example')).toEqual([]);
    for (const changed of [{ page_open: false }, { loading: true }, { active: true }, { id: '' }]) {
      expect(browserSuggestions({ ...valid, tabs: [{ ...valid.tabs[1], ...changed }] }, 'example')).toEqual([]);
    }
    for (const changed of [{ sequence: undefined }, { sequence: 0 }, { sequence: Infinity },
      { active_tab_id: null }, { navigation: null }]) {
      expect(browserSuggestions({ ...valid, ...changed }, 'example')).toEqual([]);
    }
  });

  it('caps suggestions and preserves a chosen tab only while its identity and position stay the same', () => {
    const rows = browserSuggestions(state(...Array.from({ length: 7 }, (_, i) => 'https://example' + i + '.test/')), 'ex');
    expect(rows).toHaveLength(5);
    expect(sameSuggestion(rows[0], { ...rows[0], sequence: 48 })).toBe(true);
    expect(sameSuggestion(rows[0], { ...rows[0], tabId: 'tab_new' })).toBe(false);
    expect(sameSuggestion(rows[0], { ...rows[0], position: 4 })).toBe(false);
    expect(sameSuggestion(rows[0], { ...rows[0], origin: 'https://other.test' })).toBe(false);
  });
});
