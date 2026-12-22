// T38 — pure helper tests for the in-app Browser panel.
//
// The URL cases mirror `validate_browser_url` in
// `apps/desktop/src-tauri/src/browser.rs` (the backend is the authority and
// re-validates everything); keeping the same table on both sides means the
// URL bar shows the same inline error the host would return.
import { describe, expect, it } from 'vitest';
import {
  BROWSER_DOM_OVERLAY_SELECTOR,
  BROWSER_EMPTY_SELECTION_NOTICE,
  BROWSER_MAX_ZOOM,
  BROWSER_MIN_ZOOM,
  BROWSER_ZOOM_STEPS,
  activeBrowserTab,
  browserFindCountLabel,
  browserPageTitle,
  browserQuoteHost,
  browserSecurity,
  browserSelectionQuote,
  browserStatusLabel,
  browserTabLabel,
  canZoomBrowser,
  clampBrowserZoom,
  computeBrowserFrame,
  describeBrowserError,
  domOverlayOpen,
  externalBrowserUrl,
  formatBrowserZoom,
  framesEqual,
  hasExplicitScheme,
  hiddenBrowserFrame,
  isLocalHttpHost,
  normalizeBrowserUrl,
  normalizeBrowserAddress,
  type BrowserFrame,
} from '../lib/browser';

describe('explicit local address input', () => {
  it.each([
    [':1', 'http://localhost:1/'],
    [' :5173/app?v=1#example ', 'http://localhost:5173/app?v=1#example'],
    [':80?lang=en', 'http://localhost/?lang=en'],
    [':65535#top', 'http://localhost:65535/#top'],
    [':3000/a b', 'http://localhost:3000/a%20b'],
    [':3000//example.com', 'http://localhost:3000//example.com'],
  ])('expands %j only for typed input', (input, expected) => {
    expect(normalizeBrowserAddress(input)).toEqual({ ok: true, url: expected });
    expect(normalizeBrowserUrl(input).ok).toBe(false);
    expect(externalBrowserUrl(input)).toBeNull();
  });

  it('rejects malformed ports, authority changes and oversized encoded paths', () => {
    for (const input of [':', ':0', ':65536', ':000001', ':+80', ':-1', ':1.5', ':１２',
      ':8080@example.com', ':8080\\@example.com', ':123:456', ':123#x\ny', '::1', ':8080 /',
      ':8080/' + ' '.repeat(4096) + 'x', 'javascript:alert(1)', 'http://example.com/', 'file:///tmp',
      'https://user:password@example.com/']) {
      expect(normalizeBrowserAddress(input).ok, input).toBe(false);
    }
    expect(normalizeBrowserAddress('localhost:3000')).toEqual(normalizeBrowserUrl('localhost:3000'));
  });
});

describe('normalizeBrowserUrl — allowed URLs (mirrors Rust policy)', () => {
  it.each([
    ['https://example.com', 'https://example.com/'],
    ['https://example.com/path?q=1#frag', 'https://example.com/path?q=1#frag'],
    ['https://localhost:8443', 'https://localhost:8443/'],
    ['https://sub.example.com:443/a', 'https://sub.example.com/a'],
    ['http://localhost', 'http://localhost/'],
    ['http://localhost:3000/page', 'http://localhost:3000/page'],
    ['http://127.0.0.1:8080/fixture.html', 'http://127.0.0.1:8080/fixture.html'],
    ['http://[::1]:3000/', 'http://[::1]:3000/'],
    ['http://192.168.1.20:5173/', 'http://192.168.1.20:5173/'],
    ['http://10.0.0.5/', 'http://10.0.0.5/'],
    ['http://172.16.4.2/', 'http://172.16.4.2/'],
    ['http://169.254.1.2/', 'http://169.254.1.2/'],
    ['http://100.64.0.7/', 'http://100.64.0.7/'],
    ['http://devbox:3000/', 'http://devbox:3000/'],
    ['http://app.local/', 'http://app.local/'],
    ['http://foo.localhost:8080/', 'http://foo.localhost:8080/'],
    ['about:blank', 'about:blank'],
  ])('accepts %s', (input, expected) => {
    expect(normalizeBrowserUrl(input)).toEqual({ ok: true, url: expected });
  });

  it('defaults bare hosts to https and local hosts to http', () => {
    expect(normalizeBrowserUrl('example.com')).toEqual({
      ok: true,
      url: 'https://example.com/',
    });
    expect(normalizeBrowserUrl('example.com:8080/docs')).toEqual({
      ok: true,
      url: 'https://example.com:8080/docs',
    });
    expect(normalizeBrowserUrl('localhost:3000')).toEqual({
      ok: true,
      url: 'http://localhost:3000/',
    });
    expect(normalizeBrowserUrl('  localhost:5173/app  ')).toEqual({
      ok: true,
      url: 'http://localhost:5173/app',
    });
    expect(normalizeBrowserUrl('127.0.0.1:8080')).toEqual({
      ok: true,
      url: 'http://127.0.0.1:8080/',
    });
    expect(normalizeBrowserUrl('192.168.0.10:3000')).toEqual({
      ok: true,
      url: 'http://192.168.0.10:3000/',
    });
    expect(normalizeBrowserUrl('devbox:5173')).toEqual({
      ok: true,
      url: 'http://devbox:5173/',
    });
  });
});

describe('normalizeBrowserUrl — rejected URLs with clean inline errors', () => {
  it.each([
    ['', 'Enter a URL to open.'],
    ['   ', 'Enter a URL to open.'],
    ['file:///etc/passwd', 'not `file:`'],
    ['javascript:alert(1)', 'not `javascript:`'],
    ['data:text/html,<h1>hi</h1>', 'not `data:`'],
    ['blob:https://example.com/abc', 'not `blob:`'],
    ['ftp://example.com/file', 'not `ftp:`'],
    ['chrome://settings', 'not `chrome:`'],
    ['about:srcdoc', 'not `about:`'],
    ['https://user:pass@example.com/', 'embedded username or password'],
    ['https://user@example.com/', 'embedded username or password'],
    ['http://user:pass@localhost:3000/', 'embedded username or password'],
    ['http://example.com/', 'Plain http:// is only allowed'],
    ['http://8.8.8.8/', 'Plain http:// is only allowed'],
    ['http://172.32.0.1/', 'Plain http:// is only allowed'],
    ['not a url', 'not a valid URL'],
    ['//example.com/path', 'not a valid URL'],
  ])('rejects %j with %j', (input, expected) => {
    const result = normalizeBrowserUrl(input);
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.error).toContain(expected);
  });

  it('rejects control characters and over-long URLs', () => {
    const control = normalizeBrowserUrl('https://example.com/\nnext');
    expect(control.ok).toBe(false);
    if (!control.ok) expect(control.error).toContain('control characters');
    const long = `https://example.com/${'a'.repeat(9000)}`;
    const result = normalizeBrowserUrl(long);
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.error).toContain('too long');
  });

  it('never echoes a credential into the error message', () => {
    const result = normalizeBrowserUrl('https://alice:hunter2@example.com/');
    expect(result.ok).toBe(false);
    if (!result.ok) {
      expect(result.error).not.toContain('alice');
      expect(result.error).not.toContain('hunter2');
    }
  });
});

describe('host + scheme helpers', () => {
  it('classifies local/private hosts like the Rust policy', () => {
    for (const local of [
      'localhost',
      'foo.localhost',
      'app.local',
      '127.0.0.1',
      '10.1.2.3',
      '172.16.0.1',
      '172.31.255.255',
      '192.168.1.1',
      '169.254.0.1',
      '100.64.0.1',
      '[::1]',
      '::1',
      'fc00::1',
      'fd12:3456::1',
      'fe80::1',
      'devbox',
    ]) {
      expect(isLocalHttpHost(local), local).toBe(true);
    }
    for (const remote of [
      'example.com',
      '8.8.8.8',
      '172.15.0.1',
      '172.32.0.1',
      '100.128.0.1',
      '2001:4860:4860::8888',
      '',
    ]) {
      expect(isLocalHttpHost(remote), remote).toBe(false);
    }
  });

  it('distinguishes explicit schemes from host:port input', () => {
    expect(hasExplicitScheme('https://example.com')).toBe(true);
    expect(hasExplicitScheme('javascript:alert(1)')).toBe(true);
    expect(hasExplicitScheme('about:blank')).toBe(true);
    expect(hasExplicitScheme('localhost:3000')).toBe(false);
    expect(hasExplicitScheme('example.com:8080')).toBe(false);
    expect(hasExplicitScheme('[::1]:3000')).toBe(false);
  });

  it('offers an external URL only for real http(s) pages', () => {
    expect(externalBrowserUrl('https://example.com/a?b=1')).toBe('https://example.com/a?b=1');
    expect(externalBrowserUrl('http://localhost:3000/')).toBe('http://localhost:3000/');
    expect(externalBrowserUrl('https://example.test/--flag?x=1&y=2#part'))
      .toBe('https://example.test/--flag?x=1&y=2#part');
    expect(externalBrowserUrl('--flag')).toBeNull();
    expect(externalBrowserUrl('http://example.test/')).toBeNull();
    expect(externalBrowserUrl('example.test')).toBeNull();
    expect(externalBrowserUrl('localhost:4000')).toBeNull();
    expect(externalBrowserUrl('about:blank')).toBeNull();
    expect(externalBrowserUrl('')).toBeNull();
    expect(externalBrowserUrl('https://user:pass@example.com/')).toBeNull();
  });
});

describe('native webview geometry', () => {
  it('maps the measured content rect to a logical-pixel frame', () => {
    expect(
      computeBrowserFrame({ left: 412.4, top: 99.6, width: 520, height: 601.2 }, true),
    ).toEqual({ visible: true, x: 412, y: 100, w: 520, h: 601 });
  });

  it('returns null (hide) when inactive, unmeasured, tiny or non-finite', () => {
    expect(computeBrowserFrame({ left: 0, top: 0, width: 500, height: 500 }, false)).toBeNull();
    expect(computeBrowserFrame(null, true)).toBeNull();
    expect(computeBrowserFrame({ left: 0, top: 0, width: 4, height: 500 }, true)).toBeNull();
    expect(computeBrowserFrame({ left: 0, top: 0, width: 500, height: 7 }, true)).toBeNull();
    expect(
      computeBrowserFrame({ left: Number.NaN, top: 0, width: 500, height: 500 }, true),
    ).toBeNull();
  });

  it('clamps negative origins and keeps the last position when hiding', () => {
    expect(computeBrowserFrame({ left: -3, top: -8, width: 520, height: 600 }, true)).toEqual({
      visible: true,
      x: 0,
      y: 0,
      w: 520,
      h: 600,
    });
    const last: BrowserFrame = { visible: true, x: 420, y: 100, w: 520, h: 600 };
    expect(hiddenBrowserFrame(last)).toEqual({ visible: false, x: 420, y: 100, w: 520, h: 600 });
    expect(hiddenBrowserFrame(null)).toEqual({ visible: false, x: 0, y: 0, w: 1, h: 1 });
  });

  it('compares frames so the rAF loop only invokes on real changes', () => {
    const a: BrowserFrame = { visible: true, x: 1, y: 2, w: 3, h: 4 };
    expect(framesEqual(a, { ...a })).toBe(true);
    expect(framesEqual(a, { ...a, w: 5 })).toBe(false);
    expect(framesEqual(a, { ...a, visible: false })).toBe(false);
    expect(framesEqual(null, null)).toBe(true);
    expect(framesEqual(a, null)).toBe(false);
  });
});

describe('HTML overlay probe', () => {
  it('covers the untracked popovers that can float above the workbench', () => {
    for (const selector of [
      '.context-menu',
      '.composer-popup',
      '.plus-menu',
      '.composer-access-menu',
      '.composer-agent-menu',
      '.dropdown-menu',
      '.followup-queue',
      '.image-lightbox-backdrop',
      '.toast-stack .toast',
    ]) {
      expect(BROWSER_DOM_OVERLAY_SELECTOR).toContain(selector);
    }
  });

  it('queries the document and fails closed when the query throws', () => {
    const seen: string[] = [];
    const doc = {
      querySelector: (selector: string) => {
        seen.push(selector);
        return null;
      },
    } as unknown as Document;
    expect(domOverlayOpen(doc)).toBe(false);
    expect(seen).toEqual([BROWSER_DOM_OVERLAY_SELECTOR]);
    const throwing = {
      querySelector: () => {
        throw new Error('bad selector');
      },
    } as unknown as Document;
    expect(domOverlayOpen(throwing)).toBe(false);
    expect(domOverlayOpen(null)).toBe(false);
  });
});

describe('chrome copy + shortcut', () => {
  it('titles the page from title → url → new tab', () => {
    expect(browserPageTitle({ title: 'Example', url: 'https://example.com/', pageOpen: true })).toBe(
      'Example',
    );
    expect(browserPageTitle({ title: '  ', url: 'https://example.com/', pageOpen: true })).toBe(
      'https://example.com/',
    );
    expect(browserPageTitle({ title: '', url: '', pageOpen: false })).toBe('New browser tab');
  });

  it('labels browser tabs: title → host name → URL → New tab', () => {
    expect(browserTabLabel({ title: 'Second page — QA', url: 'http://127.0.0.1:8765/page2.html' })).toBe(
      'Second page — QA',
    );
    expect(browserTabLabel({ title: '  ', url: 'https://www.example.com/docs?q=1' })).toBe('example.com');
    expect(browserTabLabel({ title: '', url: 'http://localhost:3000/' })).toBe('localhost');
    expect(browserTabLabel({ title: '', url: 'about:blank' })).toBe('about:blank');
    expect(browserTabLabel({ title: '', url: 'not a url' })).toBe('not a url');
    expect(browserTabLabel({ title: '   ', url: '' })).toBe('New tab');
  });

  it('finds the active tab in a tab list (or null)', () => {
    const tabs = [
      { id: 'tab_a', active: false },
      { id: 'tab_b', active: true },
      { id: 'tab_c', active: false },
    ];
    expect(activeBrowserTab(tabs)?.id).toBe('tab_b');
    expect(activeBrowserTab([{ id: 'tab_a', active: false }])).toBeNull();
    expect(activeBrowserTab([])).toBeNull();
  });

  it('labels loading / blocked / loaded / not started states', () => {
    expect(
      browserStatusLabel({ pageOpen: true, loading: true, url: 'https://a/', error: null }),
    ).toBe('Loading…');
    expect(
      browserStatusLabel({
        pageOpen: true,
        loading: false,
        url: 'https://a/',
        error: 'Blocked navigation',
      }),
    ).toBe('Blocked');
    expect(
      browserStatusLabel({ pageOpen: true, loading: false, url: 'https://a/', error: null }),
    ).toBe('Loaded');
    expect(browserStatusLabel({ pageOpen: false, loading: false, url: '', error: null })).toBe(
      'Not started',
    );
  });

  it('classifies the URL bar origin', () => {
    expect(browserSecurity('https://example.com/')).toBe('secure');
    expect(browserSecurity('http://localhost:3000/')).toBe('local');
    expect(browserSecurity('about:blank')).toBe('none');
    expect(browserSecurity('')).toBe('none');
  });

  it('normalizes host errors to one clean line', () => {
    expect(describeBrowserError('  Open the Browser panel first.  ')).toBe(
      'Open the Browser panel first.',
    );
    expect(describeBrowserError(new Error('boom'))).toBe('boom');
    expect(describeBrowserError(null)).toBe('The in-app browser request failed.');
    expect(describeBrowserError('   ')).toBe('The in-app browser request failed.');
  });
});

describe('T53 page zoom helpers', () => {
  it('formats zoom as a clamped whole percentage', () => {
    expect(formatBrowserZoom(1)).toBe('100%');
    expect(formatBrowserZoom(0.67)).toBe('67%');
    expect(formatBrowserZoom(1.25)).toBe('125%');
    expect(formatBrowserZoom(0.5)).toBe('50%');
    expect(formatBrowserZoom(2)).toBe('200%');
    expect(formatBrowserZoom(0.01)).toBe('50%');
    expect(formatBrowserZoom(9)).toBe('200%');
    expect(formatBrowserZoom(Number.NaN)).toBe('100%');
    expect(formatBrowserZoom(Number.POSITIVE_INFINITY)).toBe('100%');
  });

  it('clamps to 50–200% and knows when zoom in/out can still move', () => {
    expect(clampBrowserZoom(1.3)).toBe(1.3);
    expect(clampBrowserZoom(0.2)).toBe(BROWSER_MIN_ZOOM);
    expect(clampBrowserZoom(4)).toBe(BROWSER_MAX_ZOOM);
    expect(canZoomBrowser(1, 'in')).toBe(true);
    expect(canZoomBrowser(1, 'out')).toBe(true);
    expect(canZoomBrowser(2, 'in')).toBe(false);
    expect(canZoomBrowser(2, 'out')).toBe(true);
    expect(canZoomBrowser(0.5, 'out')).toBe(false);
    expect(canZoomBrowser(0.5, 'in')).toBe(true);
    expect(BROWSER_ZOOM_STEPS[0]).toBe(BROWSER_MIN_ZOOM);
    expect(BROWSER_ZOOM_STEPS[BROWSER_ZOOM_STEPS.length - 1]).toBe(BROWSER_MAX_ZOOM);
    expect(BROWSER_ZOOM_STEPS).toContain(1);
  });
});

describe('T53 in-page find count label', () => {
  it('shows "2 of 7", "No matches" and nothing for an empty query', () => {
    expect(browserFindCountLabel('', 0, 0)).toBe('');
    expect(browserFindCountLabel('   ', 3, 1)).toBe('');
    expect(browserFindCountLabel('tabs', 0, 0)).toBe('No matches');
    expect(browserFindCountLabel('tabs', 7, 2)).toBe('2 of 7');
    expect(browserFindCountLabel('tabs', 1, 1)).toBe('1 of 1');
    expect(browserFindCountLabel('tabs', 3, 0)).toBe('1 of 3');
    expect(browserFindCountLabel('tabs', 3, 99)).toBe('3 of 3');
  });
});

describe('T53 browser selection → quote draft', () => {
  it('derives the Browser source host from the page URL', () => {
    expect(browserQuoteHost('https://www.example.com/docs?q=1')).toBe('example.com');
    expect(browserQuoteHost('http://127.0.0.1:8766/clean.html')).toBe('127.0.0.1');
    expect(browserQuoteHost('https://docs.example.org:8443/a')).toBe('docs.example.org');
    expect(browserQuoteHost('about:blank')).toBe('page');
    expect(browserQuoteHost('not a url')).toBe('page');
    expect(browserQuoteHost('')).toBe('page');
  });

  it('builds a browser quote draft (host detail, no turn/message anchor)', () => {
    const draft = browserSelectionQuote({
      text: '  Browse without leaving the workbench.  ',
      url: 'http://127.0.0.1:8766/clean.html',
      title: 'TruongCode — In-app browser',
    });
    expect(draft).toEqual({
      role: 'browser',
      text: '  Browse without leaving the workbench.  ',
      turnId: '',
      messageId: null,
      detail: '127.0.0.1',
    });
    expect(
      browserSelectionQuote({ text: '   \n\t ', url: 'https://example.com', title: '' }),
    ).toBeNull();
    expect(browserSelectionQuote({ text: '', url: '', title: '' })).toBeNull();
    expect(BROWSER_EMPTY_SELECTION_NOTICE).toBe('Select text in the page first.');
  });
});
