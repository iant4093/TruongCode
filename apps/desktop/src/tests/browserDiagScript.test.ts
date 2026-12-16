// @vitest-environment node
// T88 — executes the REAL `browser_diag_script.js` instrumentation in a
// controlled Node context with mocked fetch/XHR/ReadableStream responses.
//
// These tests prove the in-page half of response-body capture: fetch clone
// reads leave the original response untouched, text-like bodies are captured
// and redacted in the page, binary/stream/huge bodies are skipped, caps and
// truncation flags are set, XHR text/JSON bodies are captured after loadend
// without disturbing the page's own listeners/response, and body fields are
// omitted unless `includeBodies: true` is passed to `window.__tcDiag.read`.
import { describe, expect, it } from 'vitest';
import scriptSource from '../../src-tauri/src/browser_diag_script.js?raw';

interface NetworkItem {
  id: string;
  seq: number;
  kind: string;
  method: string;
  url: string;
  status: number;
  ok: boolean;
  durationMs: number;
  sizeBytes: number;
  startedAt: number;
  pending: boolean;
  error?: string;
  resourceType?: string;
  sizeCapped?: boolean;
  contentType?: string;
  bodySnippet?: string;
  bodyTruncated?: boolean;
  bodyBytes?: number;
  bodySkipped?: string;
}

interface NetworkPayload {
  available: boolean;
  entries: NetworkItem[];
  total: number;
  matched: number;
  errors: number;
  dropped: number;
  pageUrl: string;
  pageTitle: string;
}

interface DiagApi {
  installed: boolean;
  version: number;
  read: (options?: Record<string, unknown>) => string;
  clear: (kind: string) => number;
}

interface BridgedWindow {
  __tcDiag: DiagApi;
  fetch: (input: unknown, init?: unknown) => Promise<Response>;
  XMLHttpRequest: new () => FakeXHR;
  addEventListener: (type: string, listener: (event: unknown) => void) => void;
}

type FetchImpl = (input: unknown, init?: unknown) => Promise<Response>;

class FakeXHR {
  static handler: (xhr: FakeXHR) => void = () => undefined;
  readyState = 0;
  status = 0;
  responseType = '';
  response: unknown = null;
  responseURL = '';
  method = '';
  url = '';
  headers: Record<string, string> = {};
  listeners: Record<string, Array<(event: unknown) => void>> = {};
  private text = '';

  get responseText(): string {
    if (this.responseType !== '' && this.responseType !== 'text') {
      throw new Error('InvalidStateError: responseText is only available for text responses');
    }
    return this.text;
  }

  set responseText(value: string) {
    this.text = value;
  }

  open(method: string, url: string): void {
    this.method = method;
    this.url = String(url);
    this.readyState = 1;
  }

  getResponseHeader(name: string): string | null {
    return this.headers[name.toLowerCase()] ?? null;
  }

  addEventListener(type: string, listener: (event: unknown) => void): void {
    (this.listeners[type] ||= []).push(listener);
  }

  dispatch(type: string): void {
    for (const listener of this.listeners[type] ?? []) {
      listener.call(this, { type });
    }
  }

  send(): void {
    setTimeout(() => {
      FakeXHR.handler(this);
      this.readyState = 4;
      this.dispatch('loadend');
    }, 0);
  }
}

function createHarness(options: { fetch?: FetchImpl; xhr?: typeof FakeXHR } = {}): {
  window: BridgedWindow;
  readNetwork: (options?: Record<string, unknown>) => NetworkPayload;
  readConsole: (options?: Record<string, unknown>) => { entries: Array<{ text: string }> };
  errorListeners: Array<(event: unknown) => void>;
} {
  const errorListeners: Array<(event: unknown) => void> = [];
  const fakeConsole = {
    log: () => undefined,
    info: () => undefined,
    warn: () => undefined,
    error: () => undefined,
    debug: () => undefined,
  };
  const windowObj: Record<string, unknown> = {
    addEventListener: (type: string, listener: (event: unknown) => void) => {
      if (type === 'error') errorListeners.push(listener);
    },
    fetch: options.fetch ?? (async () => new Response('')),
  };
  if (options.xhr) windowObj.XMLHttpRequest = options.xhr;
  const documentObj = { title: 'T88 fixture' };
  const locationObj = { href: 'http://127.0.0.1:3000/fixture?token=page-secret#frag' };
  const run = new Function(
    'window',
    'document',
    'location',
    'console',
    'URL',
    'Blob',
    'TextEncoder',
    'TextDecoder',
    'setTimeout',
    'clearTimeout',
    'Promise',
    'WeakSet',
    'WeakMap',
    'Uint8Array',
    'Map',
    'Set',
    'isFinite',
    'Date',
    'JSON',
    'Math',
    'Number',
    'String',
    'Object',
    'Array',
    scriptSource,
  ) as (...args: unknown[]) => void;
  run(
    windowObj,
    documentObj,
    locationObj,
    fakeConsole,
    URL,
    Blob,
    TextEncoder,
    TextDecoder,
    setTimeout,
    clearTimeout,
    Promise,
    WeakSet,
    WeakMap,
    Uint8Array,
    Map,
    Set,
    isFinite,
    Date,
    JSON,
    Math,
    Number,
    String,
    Object,
    Array,
  );
  const bridged = windowObj as unknown as BridgedWindow;
  const readNetwork = (readOptions: Record<string, unknown> = {}): NetworkPayload => {
    const raw = bridged.__tcDiag.read({ kind: 'network', limit: 250, ...readOptions });
    return JSON.parse(raw) as NetworkPayload;
  };
  const readConsole = (readOptions: Record<string, unknown> = {}) => {
    const raw = bridged.__tcDiag.read({ kind: 'console', limit: 400, ...readOptions });
    return JSON.parse(raw) as { entries: Array<{ text: string }> };
  };
  return { window: bridged, readNetwork, readConsole, errorListeners };
}

async function waitFor<T>(probe: () => T | undefined | false | null, timeoutMs = 1000): Promise<T> {
  const started = Date.now();
  for (;;) {
    const value = probe();
    if (value) return value;
    if (Date.now() - started > timeoutMs) {
      throw new Error('Timed out waiting for diagnostics capture');
    }
    await new Promise<void>((resolve) => setTimeout(resolve, 5));
  }
}

function entryAt(payload: NetworkPayload, suffix: string): NetworkItem {
  const found = payload.entries.find((entry) => entry.url.endsWith(suffix));
  if (!found) throw new Error(`No network entry for ${suffix}: ${JSON.stringify(payload)}`);
  return found;
}

function bytesOf(text: string): number {
  return new TextEncoder().encode(text).byteLength;
}

describe('T88 browser_diag_script — fetch response bodies', () => {
  it('captures a redacted JSON snippet only with includeBodies and leaves the response untouched', async () => {
    const original = '{"token":"SEKRET","ok":true,"note":"hello"}';
    let nativeCalls = 0;
    const harness = createHarness({
      fetch: async () => {
        nativeCalls += 1;
        return new Response(original, {
          status: 200,
          headers: {
            'content-type': 'application/json; charset=utf-8',
            'content-length': String(bytesOf(original)),
          },
        });
      },
    });
    const response = await harness.window.fetch(
      'http://127.0.0.1:3000/api/json?token=querysecret#frag',
    );
    // The page's original response is fully readable afterwards.
    expect(await response.json()).toEqual({ token: 'SEKRET', ok: true, note: 'hello' });
    await waitFor(() => {
      const payload = harness.readNetwork({ includeBodies: true });
      return payload.entries[0]?.bodySnippet;
    });

    // Default read (no includeBodies): T76 shape, no body fields/secret.
    const plain = harness.readNetwork();
    const plainJson = JSON.stringify(plain);
    expect(plainJson).not.toContain('SEKRET');
    expect(plainJson).not.toContain('querysecret');
    expect(plain.entries[0].bodySnippet).toBeUndefined();
    expect(plain.entries[0].contentType).toBeUndefined();
    expect(plain.entries[0].bodyTruncated).toBeUndefined();
    expect(plain.entries[0].bodyBytes).toBeUndefined();
    expect(Object.keys(plain.entries[0])).not.toContain('contentType');

    // Opt-in read: sanitized URL, content type, redacted snippet, exact caps.
    const withBodies = harness.readNetwork({ includeBodies: true });
    const entry = entryAt(withBodies, '/api/json?token=REDACTED');
    expect(entry.url).toBe('http://127.0.0.1:3000/api/json?token=REDACTED');
    expect(entry.kind).toBe('fetch');
    expect(entry.method).toBe('GET');
    expect(entry.status).toBe(200);
    expect(entry.ok).toBe(true);
    expect(entry.pending).toBe(false);
    expect(entry.contentType).toBe('application/json');
    expect(entry.bodyBytes).toBe(bytesOf(original));
    expect(entry.bodyTruncated).toBe(false);
    expect(entry.bodySkipped).toBeUndefined();
    expect(entry.bodySnippet).toBeDefined();
    const snippet = entry.bodySnippet as string;
    expect(snippet).not.toContain('SEKRET');
    expect(snippet).not.toContain('querysecret');
    expect(JSON.parse(snippet)).toEqual({ token: 'REDACTED', ok: true, note: 'hello' });
    expect(JSON.stringify(withBodies)).not.toContain('SEKRET');
    expect(nativeCalls).toBe(1);
    // The page title/URL metadata is still returned, sanitized.
    expect(withBodies.pageTitle).toBe('T88 fixture');
    expect(withBodies.pageUrl).toContain('token=REDACTED');
  });

  it('caps long text at 2,000 chars / 2 KiB and skips binary, event-stream and >512 KiB bodies', async () => {
    const huge = 'B'.repeat(600_000);
    const harness = createHarness({
      fetch: async (input) => {
        const url = String(input);
        if (url.endsWith('/long')) {
          return new Response('A'.repeat(5000), {
            status: 200,
            headers: { 'content-type': 'text/plain', 'content-length': '5000' },
          });
        }
        if (url.endsWith('/huge')) {
          return new Response(huge, {
            status: 200,
            headers: { 'content-type': 'application/json', 'content-length': String(bytesOf(huge)) },
          });
        }
        if (url.endsWith('/binary')) {
          return new Response(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x00, 0xff]), {
            status: 200,
            headers: { 'content-type': 'image/png', 'content-length': '6' },
          });
        }
        if (url.endsWith('/stream')) {
          return new Response('data: hi\n\n', {
            status: 200,
            headers: { 'content-type': 'text/event-stream' },
          });
        }
        if (url.endsWith('/nosize')) {
          return new Response('small text body', {
            status: 200,
            headers: { 'content-type': 'text/plain' },
          });
        }
        return new Response('{"error":"bad","token":"LEAK"}', {
          status: 500,
          headers: { 'content-type': 'application/problem+json' },
        });
      },
    });
    const base = 'http://127.0.0.1:3000';
    const [longRes, hugeRes, binaryRes, streamRes, noSizeRes, errorRes] = await Promise.all([
      harness.window.fetch(`${base}/long`),
      harness.window.fetch(`${base}/huge`),
      harness.window.fetch(`${base}/binary`),
      harness.window.fetch(`${base}/stream`),
      harness.window.fetch(`${base}/nosize`),
      harness.window.fetch(`${base}/fail500`),
    ]);
    // Page semantics are untouched for every response kind.
    expect(await longRes.text()).toHaveLength(5000);
    expect(await hugeRes.text()).toHaveLength(600_000);
    expect(Array.from(new Uint8Array(await binaryRes.arrayBuffer()))).toEqual([
      0x89, 0x50, 0x4e, 0x47, 0x00, 0xff,
    ]);
    expect(await streamRes.text()).toBe('data: hi\n\n');
    expect(await noSizeRes.text()).toBe('small text body');
    expect(await errorRes.text()).toContain('LEAK');

    await waitFor(() => {
      const payload = harness.readNetwork({ includeBodies: true });
      if (payload.entries.length < 6) return false;
      const ready = payload.entries.every(
        (entry) =>
          !entry.pending &&
          (entry.bodySnippet !== undefined || entry.bodySkipped !== undefined),
      );
      return ready ? payload : false;
    });
    const payload = harness.readNetwork({ includeBodies: true });

    const longEntry = entryAt(payload, '/long');
    expect(longEntry.contentType).toBe('text/plain');
    expect(longEntry.bodySkipped).toBeUndefined();
    expect(longEntry.bodyTruncated).toBe(true);
    expect(longEntry.bodyBytes).toBe(2048);
    expect(longEntry.bodySnippet?.length).toBe(2000);
    expect(longEntry.bodySnippet?.endsWith('…')).toBe(true);
    expect(longEntry.bodySnippet?.startsWith('AAAA')).toBe(true);
    // size came from Content-Length; the original body was not truncated.
    expect(longEntry.sizeBytes).toBe(5000);
    expect(longEntry.sizeCapped).toBeUndefined();

    const hugeEntry = entryAt(payload, '/huge');
    expect(hugeEntry.contentType).toBe('application/json');
    expect(hugeEntry.bodySkipped).toBe('too-large');
    expect(hugeEntry.bodySnippet).toBeUndefined();
    expect(hugeEntry.sizeBytes).toBe(600_000);

    const binaryEntry = entryAt(payload, '/binary');
    expect(binaryEntry.contentType).toBe('image/png');
    expect(binaryEntry.bodySkipped).toBe('not-text');
    expect(binaryEntry.bodySnippet).toBeUndefined();
    expect(binaryEntry.sizeBytes).toBe(6);

    const streamEntry = entryAt(payload, '/stream');
    expect(streamEntry.contentType).toBe('text/event-stream');
    expect(streamEntry.bodySkipped).toBe('streaming');
    expect(streamEntry.bodySnippet).toBeUndefined();

    const noSizeEntry = entryAt(payload, '/nosize');
    expect(noSizeEntry.bodySnippet).toBe('small text body');
    expect(noSizeEntry.bodyTruncated).toBe(false);
    expect(noSizeEntry.bodyBytes).toBe(bytesOf('small text body'));
    expect(noSizeEntry.sizeBytes).toBe(bytesOf('small text body'));

    // Non-2xx text-like bodies are captured and redacted too.
    const errorEntry = entryAt(payload, '/fail500');
    expect(errorEntry.status).toBe(500);
    expect(errorEntry.ok).toBe(false);
    expect(errorEntry.contentType).toBe('application/problem+json');
    expect(errorEntry.bodySnippet).not.toContain('LEAK');
    expect(JSON.parse(errorEntry.bodySnippet as string)).toEqual({
      token: 'REDACTED',
      error: 'bad',
    });
    // Default read never exposes any snippet.
    expect(JSON.stringify(harness.readNetwork())).not.toContain('LEAK');
    expect(JSON.stringify(payload)).not.toContain('LEAK');
  });

  it('reports failed fetch requests with status 0 and no fabricated body', async () => {
    const harness = createHarness({
      fetch: async () => {
        throw new TypeError('Failed to fetch');
      },
    });
    await expect(harness.window.fetch('http://127.0.0.1:3000/down')).rejects.toThrow(
      'Failed to fetch',
    );
    await waitFor(() => {
      const payload = harness.readNetwork({ includeBodies: true });
      return payload.entries.length === 1 && !payload.entries[0].pending;
    });
    const entry = entryAt(harness.readNetwork({ includeBodies: true }), '/down');
    expect(entry.kind).toBe('fetch');
    expect(entry.status).toBe(0);
    expect(entry.ok).toBe(false);
    expect(entry.error).toContain('Failed to fetch');
    expect(entry.bodySnippet).toBeUndefined();
    expect(entry.bodyTruncated).toBeUndefined();
    expect(entry.bodyBytes).toBeUndefined();
    expect(entry.contentType).toBeUndefined();
  });

  it('redacts quoted JSON-like assignments in truncated text bodies', async () => {
    const raw =
      '{"token":"SEKRET","ok":true,"note":"ghp_abcdefghijklmnopqrstuvwxyz0123456789","password":"hunter2"';
    const harness = createHarness({
      fetch: async () =>
        new Response(raw, {
          status: 200,
          headers: { 'content-type': 'text/plain', 'content-length': String(bytesOf(raw)) },
        }),
    });
    const response = await harness.window.fetch('http://127.0.0.1:3000/truncated.json');
    expect(await response.text()).toBe(raw);
    await waitFor(() => harness.readNetwork({ includeBodies: true }).entries[0]?.bodySnippet);
    const snippet = entryAt(harness.readNetwork({ includeBodies: true }), '/truncated.json')
      .bodySnippet as string;
    expect(snippet).not.toContain('SEKRET');
    expect(snippet).not.toContain('hunter2');
    expect(snippet).not.toContain('ghp_');
    expect(snippet).toContain('"token":"REDACTED"');
    expect(snippet).toContain('"ok":true');
    expect(snippet).toContain('"password":"REDACTED"');
  });
});

describe('T88 browser_diag_script — XMLHttpRequest response bodies', () => {
  const originalHandler = FakeXHR.handler;

  function installXhrHandler(): void {
    FakeXHR.handler = (xhr) => {
      const textEncoder = new TextEncoder();
      if (xhr.url.endsWith('/json')) {
        const value = { token: 'SEKRET', ok: true, note: 'hello' };
        const text = JSON.stringify(value);
        xhr.status = 200;
        xhr.headers = {
          'content-type': 'application/json; charset=utf-8',
          'content-length': String(textEncoder.encode(text).length),
        };
        xhr.response = value;
      } else if (xhr.url.endsWith('/text')) {
        xhr.status = 200;
        xhr.headers = { 'content-type': 'text/plain', 'content-length': '23' };
        xhr.responseText = 'hello token=SEKRET&ok=1';
      } else if (xhr.url.endsWith('/large')) {
        xhr.status = 200;
        xhr.headers = { 'content-type': 'text/plain', 'content-length': '5000' };
        xhr.responseText = 'Z'.repeat(5000);
      } else if (xhr.url.endsWith('/huge')) {
        xhr.status = 200;
        xhr.headers = { 'content-type': 'application/json', 'content-length': '600000' };
        xhr.responseText = '';
      } else if (xhr.url.endsWith('/binary')) {
        xhr.status = 200;
        xhr.headers = { 'content-type': 'image/png', 'content-length': '4' };
        xhr.response = new Uint8Array([1, 2, 3, 4]).buffer;
      } else {
        xhr.status = 0;
        xhr.responseText = '';
      }
    };
  }

  function request(
    harness: ReturnType<typeof createHarness>,
    path: string,
    responseType: '' | 'text' | 'json' | 'arraybuffer' = '',
  ): Promise<{ xhr: FakeXHR; pageSawLoadend: boolean }> {
    return new Promise((resolve, reject) => {
      const xhr = new harness.window.XMLHttpRequest();
      xhr.responseType = responseType;
      xhr.open('GET', `http://127.0.0.1:3000${path}`);
      let pageSawLoadend = false;
      xhr.addEventListener('loadend', () => {
        pageSawLoadend = true;
      });
      xhr.addEventListener('error', () => {
        // The error event is still delivered to page listeners.
      });
      xhr.addEventListener('loadend', () => resolve({ xhr, pageSawLoadend }));
      try {
        xhr.send();
      } catch (error) {
        reject(error);
      }
    });
  }

  it('captures text and JSON XHR bodies after loadend without changing page semantics', async () => {
    installXhrHandler();
    try {
      const harness = createHarness({ xhr: FakeXHR });
      const json = await request(harness, '/json', 'json');
      // Page's own loadend listener and response object are intact.
      expect(json.pageSawLoadend).toBe(true);
      expect(json.xhr.status).toBe(200);
      expect(json.xhr.response).toEqual({ token: 'SEKRET', ok: true, note: 'hello' });
      // responseText must stay unavailable for JSON responses (script must not touch it).
      expect(() => json.xhr.responseText).toThrow();

      const text = await request(harness, '/text', 'text');
      expect(text.pageSawLoadend).toBe(true);
      expect(text.xhr.responseText).toBe('hello token=SEKRET&ok=1');

      await waitFor(() => {
        const payload = harness.readNetwork({ includeBodies: true });
        const j = payload.entries.find((entry) => entry.url.endsWith('/json'));
        const t = payload.entries.find((entry) => entry.url.endsWith('/text'));
        return j?.bodySnippet && t?.bodySnippet ? payload : false;
      });
      const plain = harness.readNetwork();
      expect(plain.entries.some((entry) => entry.bodySnippet !== undefined)).toBe(false);
      expect(JSON.stringify(plain)).not.toContain('SEKRET');

      const payload = harness.readNetwork({ includeBodies: true });
      const jsonEntry = entryAt(payload, '/json');
      expect(jsonEntry.kind).toBe('xhr');
      expect(jsonEntry.method).toBe('GET');
      expect(jsonEntry.contentType).toBe('application/json');
      expect(jsonEntry.bodySnippet).toBeDefined();
      expect(jsonEntry.bodySnippet).not.toContain('SEKRET');
      expect(JSON.parse(jsonEntry.bodySnippet as string)).toEqual({
        token: 'REDACTED',
        ok: true,
        note: 'hello',
      });
      expect(jsonEntry.bodyTruncated).toBe(false);
      expect(jsonEntry.bodyBytes).toBe(bytesOf(JSON.stringify({ token: 'SEKRET', ok: true, note: 'hello' })));

      const textEntry = entryAt(payload, '/text');
      expect(textEntry.contentType).toBe('text/plain');
      expect(textEntry.bodySnippet).toBe('hello token=REDACTED&ok=1');
      expect(textEntry.bodyTruncated).toBe(false);
      expect(textEntry.bodyBytes).toBe(23);
      expect(textEntry.sizeBytes).toBe(23);
      expect(JSON.stringify(payload)).not.toContain('SEKRET');
    } finally {
      FakeXHR.handler = originalHandler;
    }
  });

  it('caps XHR text, skips over-512-KiB and binary responses, and reports failures', async () => {
    installXhrHandler();
    try {
      const harness = createHarness({ xhr: FakeXHR });
      const large = await request(harness, '/large', 'text');
      expect(large.xhr.responseText).toHaveLength(5000);
      const huge = await request(harness, '/huge', 'text');
      expect(huge.xhr.responseText).toBe('');
      const binary = await request(harness, '/binary', 'arraybuffer');
      expect(binary.xhr.response).toBeInstanceOf(ArrayBuffer);
      const failed = await request(harness, '/error', 'text');
      expect(failed.pageSawLoadend).toBe(true);
      expect(failed.xhr.status).toBe(0);

      await waitFor(() => {
        const payload = harness.readNetwork({ includeBodies: true });
        if (payload.entries.length < 4) return false;
        return payload.entries.every((entry) => !entry.pending) ? payload : false;
      });
      const payload = harness.readNetwork({ includeBodies: true });

      const largeEntry = entryAt(payload, '/large');
      expect(largeEntry.contentType).toBe('text/plain');
      expect(largeEntry.bodyTruncated).toBe(true);
      expect(largeEntry.bodyBytes).toBe(2048);
      expect(largeEntry.bodySnippet?.length).toBe(2000);
      expect(largeEntry.bodySnippet?.endsWith('…')).toBe(true);
      expect(largeEntry.sizeBytes).toBe(5000);

      const hugeEntry = entryAt(payload, '/huge');
      expect(hugeEntry.contentType).toBe('application/json');
      expect(hugeEntry.bodySkipped).toBe('too-large');
      expect(hugeEntry.bodySnippet).toBeUndefined();
      expect(hugeEntry.sizeBytes).toBe(600000);

      const binaryEntry = entryAt(payload, '/binary');
      expect(binaryEntry.contentType).toBe('image/png');
      expect(binaryEntry.bodySkipped).toBe('not-text');
      expect(binaryEntry.bodySnippet).toBeUndefined();

      const failedEntry = entryAt(payload, '/error');
      expect(failedEntry.kind).toBe('xhr');
      expect(failedEntry.status).toBe(0);
      expect(failedEntry.ok).toBe(false);
      expect(failedEntry.error).toBe('Network error');
      expect(failedEntry.bodySnippet).toBeUndefined();
      expect(failedEntry.bodyBytes).toBeUndefined();
      expect(JSON.stringify(payload)).not.toContain('SEKRET');
    } finally {
      FakeXHR.handler = originalHandler;
    }
  });
});

describe('T88 browser_diag_script — clear/read invariants', () => {
  it('clears network bodies with the ring and leaves console capture unchanged', async () => {
    const harness = createHarness({
      fetch: async () =>
        new Response('{"token":"SEKRET"}', {
          status: 200,
          headers: { 'content-type': 'application/json', 'content-length': '19' },
        }),
    });
    await harness.window.fetch('http://127.0.0.1:3000/api/one');
    harness.errorListeners.forEach((listener) =>
      listener({ error: { name: 'Error', message: 'boom' }, message: 'boom' }),
    );
    await waitFor(() => harness.readNetwork({ includeBodies: true }).entries[0]?.bodySnippet);
    expect(harness.readConsole().entries.length).toBeGreaterThan(0);
    const cleared = harness.window.__tcDiag.clear('network');
    expect(cleared).toBe(1);
    const empty = harness.readNetwork({ includeBodies: true });
    expect(empty.entries).toEqual([]);
    expect(empty.total).toBe(0);
    // Console ring is untouched by a network clear.
    expect(harness.readConsole().entries.length).toBeGreaterThan(0);
  });
});
