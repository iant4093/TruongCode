import { describe, expect, it } from 'vitest';
import { EMPTY_BROWSER_STATE, type BrowserState } from '../contract';
import { browserSite } from '../lib/browser';

function state(url: string): BrowserState {
  const tab = { id: 'tab_one', title: 'Private title', url, active: true, page_open: true, loading: false, zoom: 1 };
  return { ...EMPTY_BROWSER_STATE, page_open: true, url, navigation: 7, sequence: 11, active_tab_id: tab.id, tabs: [tab] };
}

describe('site information for the native address', () => {
  it('keeps only the canonical origin and distinguishes the scheme from a trust assertion', () => {
    expect(browserSite(state('https://Bücher.example:443/path/to/hidden?token=private#secret'))).toEqual({
      origin: 'https://xn--bcher-kva.example', label: 'HTTPS address', sequence: 11, https: true,
    });
    expect(browserSite(state('https://localhost:8888/'))?.label).toBe('HTTPS address');
    for (const host of ['localhost.', 'app.localhost', '127.0.0.1', '127.10.0.1', '[::1]']) {
      expect(browserSite(state('http://' + host + ':4210/'))).toEqual({
        origin: 'http://' + host + ':4210', label: 'Loopback HTTP address', sequence: 11, https: false,
      });
    }
    for (const host of ['192.168.1.1', '127.local', 'localhost.local', 'devbox', '10.0.0.1', '[fd00::1]', '0.0.0.0']) {
      expect(browserSite(state('http://' + host + '/'))?.label).toBe('HTTP address');
    }
  });

  it('never describes rejected or ambiguous addresses, secrets or the blank tab', () => {
    for (const url of ['about:blank', 'https://user@example.test', 'https://a:b@example.test', 'https://@example.test',
      'https://example.test\\@localhost', 'https:///example.test', 'https://example.test\n/', 'https://exam\tple.test',
      ' https://example.test', 'https://example.test/private\u0085', 'http://127.0.0.1.example.test/',
      'http://example.test', 'file:///secret', 'data:text/html,private', '0', 'https://[',
      'https://' + 'a'.repeat(330) + '.example/', 'https://example.test/' + 'a'.repeat(8192)]) {
      expect(browserSite(state(url))).toBeNull();
    }
  });

  it('requires one matching, loaded, current owner with a valid version', () => {
    const page = state('https://example.test/');
    const tab = page.tabs[0];
    for (const mismatch of [
      { page_open: false }, { loading: true }, { error: 'Navigation failed.' }, { active_tab_id: null },
      { navigation: -1 }, { navigation: undefined }, { sequence: 0 }, { sequence: 1.5 },
      { sequence: undefined }, { sequence: Number.MAX_SAFE_INTEGER + 1 }, { active_tab_id: 'tab_2' },
      { tabs: [] }, { tabs: [tab, { ...tab, active: false }] }, { tabs: [tab, { ...tab, id: 'tab_2' }] },
      { tabs: [{ ...tab, active: false }] }, { tabs: [{ ...tab, page_open: false }] },
      { tabs: [{ ...tab, loading: true }] }, { tabs: [{ ...tab, url: tab.url + '#next' }] },
    ]) {
      expect(browserSite({ ...page, ...mismatch })).toBeNull();
    }
  });
});
