// @vitest-environment node
// T94 — executes the REAL `browser_diag_script.js` instrumentation with a fake
// native WebSocket. Proves the wrapper preserves page semantics (subclassing,
// static constants, instanceof, event handlers/listeners, send/close
// pass-through, unchanged errors) while capturing bounded metadata per
// connection: state, counts, payload byte sizes and close code/reason — never
// any payload content.
import { beforeEach, describe, expect, it } from 'vitest';
import scriptSource from '../../src-tauri/src/browser_diag_script.js?raw';

interface WsInfo {
  state: string;
  protocol: string;
  sentMessages: number;
  receivedMessages: number;
  sentBytes: number;
  receivedBytes: number;
  closeCode: number;
  closeReason: string;
  error?: string;
}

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
  ws?: WsInfo;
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
  cleared?: number;
  pageUrl: string;
  pageTitle: string;
}

interface DiagApi {
  installed: boolean;
  version: number;
  read: (options?: Record<string, unknown>) => string;
  clear: (kind: string) => number;
}

interface WsEvent {
  type: string;
  data?: unknown;
  code?: number;
  reason?: string;
  wasClean?: boolean;
}

type WsHandler = ((event: WsEvent) => void) | null;

class FakeWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;

  static constructError: Error | null = null;
  static nextSendError: Error | null = null;
  static nextCloseError: Error | null = null;
  static last: FakeWebSocket | null = null;
  static instances: FakeWebSocket[] = [];

  static reset(): void {
    FakeWebSocket.constructError = null;
    FakeWebSocket.nextSendError = null;
    FakeWebSocket.nextCloseError = null;
    FakeWebSocket.last = null;
    FakeWebSocket.instances = [];
  }

  url: string;
  protocol = '';
  extensions = '';
  binaryType = 'blob';
  readyState = FakeWebSocket.CONNECTING;
  bufferedAmount = 0;
  onopen: WsHandler = null;
  onmessage: WsHandler = null;
  onerror: WsHandler = null;
  onclose: WsHandler = null;
  listeners: Record<string, Array<(event: WsEvent) => void>> = {};
  sendCalls: unknown[] = [];
  closeCalls: Array<{ code?: number; reason?: string }> = [];
  protocolArg: unknown;

  constructor(url?: unknown, protocols?: unknown) {
    if (FakeWebSocket.constructError) throw FakeWebSocket.constructError;
    if (url === undefined || url === null || url === '') {
      throw new TypeError("Failed to construct 'WebSocket': 1 argument required");
    }
    this.url = String(url);
    this.protocolArg = protocols;
    FakeWebSocket.instances.push(this);
    FakeWebSocket.last = this;
  }

  addEventListener(type: string, listener: (event: WsEvent) => void): void {
    (this.listeners[type] ||= []).push(listener);
  }

  removeEventListener(type: string, listener: (event: WsEvent) => void): void {
    this.listeners[type] = (this.listeners[type] ?? []).filter((item) => item !== listener);
  }

  send(...args: unknown[]): undefined {
    if (FakeWebSocket.nextSendError) {
      const error = FakeWebSocket.nextSendError;
      FakeWebSocket.nextSendError = null;
      throw error;
    }
    if (this.readyState === FakeWebSocket.CONNECTING || this.readyState >= FakeWebSocket.CLOSING) {
      const error = new Error("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.");
      error.name = 'InvalidStateError';
      throw error;
    }
    this.sendCalls.push(args[0]);
    return undefined;
  }

  close(...args: unknown[]): undefined {
    if (FakeWebSocket.nextCloseError) {
      const error = FakeWebSocket.nextCloseError;
      FakeWebSocket.nextCloseError = null;
      throw error;
    }
    const code = args[0] as number | undefined;
    const reason = args[1] as string | undefined;
    if (code !== undefined && code !== 1000 && code !== 1001 && (code < 3000 || code > 4999)) {
      const error = new Error("Failed to execute 'close' on 'WebSocket': invalid close code.");
      error.name = 'InvalidAccessError';
      throw error;
    }
    this.closeCalls.push({ code, reason });
    this.readyState = FakeWebSocket.CLOSING;
    return undefined;
  }

  private dispatch(event: WsEvent): void {
    for (const listener of [...(this.listeners[event.type] ?? [])]) listener.call(this, event);
    const handler = (this as unknown as Record<string, WsHandler>)[`on${event.type}`];
    if (handler) handler.call(this, event);
  }

  emitOpen(): WsEvent {
    this.readyState = FakeWebSocket.OPEN;
    const event: WsEvent = { type: 'open' };
    this.dispatch(event);
    return event;
  }

  emitMessage(data: unknown): WsEvent {
    const event: WsEvent = { type: 'message', data };
    this.dispatch(event);
    return event;
  }

  emitError(): WsEvent {
    const event: WsEvent = { type: 'error' };
    this.dispatch(event);
    return event;
  }

  emitClose(code: number, reason = '', wasClean = true): WsEvent {
    this.readyState = FakeWebSocket.CLOSED;
    const event: WsEvent = { type: 'close', code, reason, wasClean };
    this.dispatch(event);
    return event;
  }
}

interface WsHarness {
  window: { __tcDiag: DiagApi; WebSocket: typeof FakeWebSocket; fetch: typeof fetch };
  readNetwork: (options?: Record<string, unknown>) => NetworkPayload;
  readRaw: (options?: Record<string, unknown>) => string;
  clearNetwork: () => number;
  errorListeners: Array<(event: unknown) => void>;
}

function createWsHarness(): WsHarness {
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
    fetch: async () => new Response(''),
    WebSocket: FakeWebSocket,
  };
  const documentObj = { title: 'T94 fixture' };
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
  const bridged = windowObj as unknown as WsHarness['window'];
  const readRaw = (readOptions: Record<string, unknown> = {}): string =>
    bridged.__tcDiag.read({ kind: 'network', limit: 250, ...readOptions });
  const readNetwork = (readOptions: Record<string, unknown> = {}): NetworkPayload =>
    JSON.parse(readRaw(readOptions)) as NetworkPayload;
  return {
    window: bridged,
    readNetwork,
    readRaw,
    clearNetwork: () => bridged.__tcDiag.clear('network'),
    errorListeners,
  };
}

function bytesOf(text: string): number {
  return new TextEncoder().encode(text).byteLength;
}

function wsEntries(payload: NetworkPayload): NetworkItem[] {
  return payload.entries.filter((entry) => entry.kind === 'websocket');
}

beforeEach(() => {
  FakeWebSocket.reset();
});

describe('T94 browser_diag_script — WebSocket wrapper semantics', () => {
  it('wraps WebSocket as a subclass: constants, instanceof, handlers, listeners, send/close pass-through', () => {
    const harness = createWsHarness();
    const Wrapped = harness.window.WebSocket;
    expect(Wrapped).not.toBe(FakeWebSocket);
    expect(Wrapped.name).toBe('WebSocket');
    expect(Wrapped.CONNECTING).toBe(0);
    expect(Wrapped.OPEN).toBe(1);
    expect(Wrapped.CLOSING).toBe(2);
    expect(Wrapped.CLOSED).toBe(3);

    const ws = new Wrapped('ws://127.0.0.1:3000/socket?token=abc', ['chat', 'json']) as unknown as FakeWebSocket;
    expect(ws).toBeInstanceOf(Wrapped);
    expect(ws).toBeInstanceOf(FakeWebSocket);
    expect(FakeWebSocket.last?.protocolArg).toEqual(['chat', 'json']);
    expect(ws.url).toBe('ws://127.0.0.1:3000/socket?token=abc');
    expect(ws.readyState).toBe(0);
    expect(ws.binaryType).toBe('blob');
    expect(ws.bufferedAmount).toBe(0);
    expect(ws.extensions).toBe('');

    const seen: Array<[string, unknown, unknown]> = [];
    const events: WsEvent[] = [];
    const listener = (event: WsEvent) => seen.push(['listener', event.data, event]);
    ws.addEventListener('message', listener);
    ws.onmessage = (event) => seen.push(['onmessage', event.data, event]);
    ws.onopen = (event) => events.push(event);
    ws.onerror = (event) => events.push(event);
    ws.onclose = (event) => events.push(event);

    ws.protocol = 'chat';
    const open = ws.emitOpen();
    expect(events[0]).toBe(open);

    const payload = { secret: 'SECRET_WS_PAYLOAD' };
    const message = ws.emitMessage(payload);
    expect(seen).toHaveLength(2);
    expect(seen[0]?.[0]).toBe('listener');
    expect(seen[1]?.[0]).toBe('onmessage');
    expect(seen[0]?.[1]).toBe(payload);
    expect(seen[1]?.[1]).toBe(payload);
    // The event object is the native event, untouched.
    expect(seen[0]?.[2]).toBe(message);
    expect(seen[1]?.[2]).toBe(message);

    ws.removeEventListener('message', listener);
    ws.emitMessage('after-removal');
    expect(seen).toHaveLength(3);
    expect(seen[2]?.[0]).toBe('onmessage');

    // send/close return values and arguments pass straight through.
    expect(ws.send('hello')).toBeUndefined();
    expect(FakeWebSocket.last?.sendCalls).toEqual(['hello']);
    expect(ws.close(1000, 'bye')).toBeUndefined();
    expect(FakeWebSocket.last?.closeCalls).toEqual([{ code: 1000, reason: 'bye' }]);
    const error = ws.emitError();
    expect(events).toContain(error);
    const close = ws.emitClose(1000, 'bye', true);
    expect(events).toContain(close);
    expect(events).toContain(open);

    // A page-visible entry exists; the earlier error event keeps the terminal
    // state at `error` even though the close event itself was clean.
    const [entry] = wsEntries(harness.readNetwork());
    expect(entry?.kind).toBe('websocket');
    expect(entry?.ws?.state).toBe('error');
    expect(entry?.error).toBe('WebSocket error');
  });

  it('records a failed construction attempt, rethrows the SAME error, and ignores a missing URL', () => {
    const harness = createWsHarness();
    const Wrapped = harness.window.WebSocket;
    const boom = new Error('SyntaxError: invalid WebSocket URL');
    FakeWebSocket.constructError = boom;
    let caught: unknown = null;
    try {
      new Wrapped('ws://user:pass@127.0.0.1:3000/bad?token=SEKRET&room=1#frag');
    } catch (error) {
      caught = error;
    }
    expect(caught).toBe(boom);
    const payload = harness.readNetwork();
    expect(payload.total).toBe(1);
    const [failed] = wsEntries(payload);
    expect(failed?.status).toBe(0);
    expect(failed?.ok).toBe(false);
    expect(failed?.pending).toBe(false);
    expect(failed?.error).toBe('WebSocket construction failed');
    expect(failed?.url).toBe('ws://127.0.0.1:3000/bad?token=REDACTED&room=1');
    expect(failed?.ws?.state).toBe('failed');
    expect(failed?.ws?.error).toBe('WebSocket construction failed');
    expect(failed?.ws?.closeCode).toBe(0);
    expect(failed?.ws?.sentMessages).toBe(0);
    expect(harness.readNetwork({ failedOnly: true }).entries).toHaveLength(1);

    // No URL at all: the native error still propagates, nothing is recorded.
    FakeWebSocket.constructError = null;
    let missing: unknown = null;
    try {
      new Wrapped();
    } catch (error) {
      missing = error;
    }
    expect(missing).toBeInstanceOf(TypeError);
    expect(missing).not.toBe(boom);
    expect(harness.readNetwork().total).toBe(1);
  });
});

describe('T94 browser_diag_script — WebSocket connection metadata', () => {
  it('captures open/send/receive/close with counts and byte sizes, updating one entry in place, and never payloads', () => {
    const harness = createWsHarness();
    const Wrapped = harness.window.WebSocket;
    const ws = new Wrapped(
      'ws://user:pass@127.0.0.1:3000/chat?token=SEKRET&room=1#frag',
    ) as unknown as FakeWebSocket;
    ws.protocol = 'chat';

    let payload = harness.readNetwork();
    expect(payload.total).toBe(1);
    expect(payload.errors).toBe(0);
    let [entry] = wsEntries(payload);
    expect(entry?.id).toMatch(/^n\d+$/);
    expect(entry?.seq).toBe(1);
    expect(entry?.method).toBe('WS');
    expect(entry?.url).toBe('ws://127.0.0.1:3000/chat?token=REDACTED&room=1');
    expect(entry?.status).toBe(0);
    expect(entry?.ok).toBe(false);
    expect(entry?.pending).toBe(true);
    expect(entry?.sizeBytes).toBe(0);
    expect(entry?.ws?.state).toBe('connecting');
    expect(entry?.ws?.sentMessages).toBe(0);
    expect(entry?.ws?.receivedMessages).toBe(0);

    ws.emitOpen();
    payload = harness.readNetwork();
    [entry] = wsEntries(payload);
    expect(entry?.status).toBe(101);
    expect(entry?.ok).toBe(true);
    expect(entry?.pending).toBe(false);
    expect(entry?.ws?.state).toBe('open');
    expect(entry?.ws?.protocol).toBe('chat');

    // sends: text (UTF-8, multi-byte), Blob, ArrayBuffer, Uint8Array view.
    const textSent = 'héllo-SECRET_WS_PAYLOAD';
    const bigBlob = new Blob(['SECRET_WS_PAYLOAD-12345']);
    const buffer = new TextEncoder().encode('SECRET_WS_PAYLOAD').buffer;
    const viewSent = new Uint8Array([1, 2, 3]);
    ws.send(textSent);
    ws.send(bigBlob);
    ws.send(buffer);
    ws.send(viewSent);

    // receives: text (UTF-8), ArrayBuffer, Blob, Uint8Array.
    const textReceived = 'hi-SECRET_WS_PAYLOAD';
    const recvArray = new TextEncoder().encode('SECRET_WS_PAYLOAD').buffer;
    const recvBlob = new Blob(['abcd-SECRET_WS_PAYLOAD']);
    const recvView = new Uint8Array([9, 8]);
    ws.emitMessage(textReceived);
    ws.emitMessage(recvArray);
    ws.emitMessage(recvBlob);
    ws.emitMessage(recvView);

    payload = harness.readNetwork();
    expect(payload.entries).toHaveLength(1); // still one row for the connection
    [entry] = wsEntries(payload);
    const sentBytes = bytesOf(textSent) + bigBlob.size + buffer.byteLength + viewSent.byteLength;
    const recvBytes =
      bytesOf(textReceived) + recvArray.byteLength + recvBlob.size + recvView.byteLength;
    expect(entry?.ws?.sentMessages).toBe(4);
    expect(entry?.ws?.sentBytes).toBe(sentBytes);
    expect(entry?.ws?.receivedMessages).toBe(4);
    expect(entry?.ws?.receivedBytes).toBe(recvBytes);
    expect(entry?.ws?.state).toBe('open');

    // Neither the plain read nor includeBodies serializes any payload bytes.
    const rawPlain = harness.readRaw();
    const rawWithBodies = harness.readRaw({ includeBodies: true });
    for (const raw of [rawPlain, rawWithBodies]) {
      expect(raw).not.toContain('SECRET_WS_PAYLOAD');
      expect(raw).not.toContain('héllo');
    }
    const withBodies = wsEntries(harness.readNetwork({ includeBodies: true }))[0];
    expect(withBodies?.bodySnippet).toBeUndefined();
    expect(withBodies?.contentType).toBeUndefined();

    ws.emitClose(1000, 'done', true);
    payload = harness.readNetwork();
    [entry] = wsEntries(payload);
    expect(entry?.ws?.state).toBe('closed');
    expect(entry?.ws?.closeCode).toBe(1000);
    expect(entry?.ws?.closeReason).toBe('done');
    expect(entry?.status).toBe(101);
    expect(entry?.ok).toBe(true);
    expect(entry?.pending).toBe(false);
    expect(entry?.durationMs).toBeGreaterThanOrEqual(0);
    // A cleanly closed WS is not "failed"; there are no errors.
    expect(payload.errors).toBe(0);
    expect(harness.readNetwork({ failedOnly: true }).entries).toEqual([]);
    expect(harness.readRaw()).not.toContain('SECRET_WS_PAYLOAD');
  });

  it('marks error events and abnormal closes as failed, keeps clean closes ok, and bounds close reasons', () => {
    const harness = createWsHarness();
    const Wrapped = harness.window.WebSocket;

    // Error event + unclean close (1006) → error state, generic label, failed.
    const a = new Wrapped('ws://127.0.0.1:3000/a') as unknown as FakeWebSocket;
    a.emitOpen();
    a.emitError();
    a.emitClose(1006, 'reset\nwith\u0007control', false);

    // Unclean close without an error event → abnormal error label.
    const b = new Wrapped('ws://127.0.0.1:3000/b') as unknown as FakeWebSocket;
    b.emitOpen();
    b.emitClose(1006, '', false);

    // Clean close 1000 → closed + ok.
    const c = new Wrapped('ws://127.0.0.1:3000/c') as unknown as FakeWebSocket;
    c.emitOpen();
    c.emitClose(1000, 'bye', true);

    // A very long / hostile close reason is single-line, control-escaped and capped.
    const d = new Wrapped('ws://127.0.0.1:3000/d') as unknown as FakeWebSocket;
    d.emitOpen();
    d.emitClose(1001, 'x'.repeat(500) + '\n' + 'y'.repeat(100), true);

    const payload = harness.readNetwork();
    const [entryA, entryB, entryC, entryD] = wsEntries(payload);
    expect(entryA?.ws?.state).toBe('error');
    expect(entryA?.status).toBe(101);
    expect(entryA?.ok).toBe(false);
    expect(entryA?.pending).toBe(false);
    expect(entryA?.error).toBe('WebSocket error');
    expect(entryA?.ws?.error).toBe('WebSocket error');
    expect(entryA?.ws?.closeCode).toBe(1006);
    expect(entryA?.ws?.closeReason).toBe('reset with\\u0007control');
    expect(entryA?.ws?.closeReason).not.toContain('\n');

    expect(entryB?.ws?.state).toBe('error');
    expect(entryB?.error).toBe('WebSocket closed abnormally');
    expect(entryB?.ws?.closeCode).toBe(1006);

    expect(entryC?.ws?.state).toBe('closed');
    expect(entryC?.ok).toBe(true);
    expect(entryC?.error).toBeUndefined();

    expect(entryD?.ws?.state).toBe('closed');
    expect(entryD?.ws?.closeCode).toBe(1001);
    expect(entryD?.ws?.closeReason.length).toBeLessThanOrEqual(200);
    expect(entryD?.ws?.closeReason.endsWith('…')).toBe(true);
    expect(entryD?.ws?.closeReason).not.toContain('\n');

    expect(payload.errors).toBe(2);
    const failed = harness.readNetwork({ failedOnly: true });
    expect(failed.entries.map((entry) => entry.url)).toEqual([
      'ws://127.0.0.1:3000/a',
      'ws://127.0.0.1:3000/b',
    ]);
  });

  it('rethrows send/close failures unchanged, counts only successful sends, and handles close-before-open', () => {
    const harness = createWsHarness();
    const Wrapped = harness.window.WebSocket;
    const ws = new Wrapped('ws://127.0.0.1:3000/fail') as unknown as FakeWebSocket;
    ws.emitOpen();

    const sendError = new Error('send exploded');
    FakeWebSocket.nextSendError = sendError;
    let caught: unknown = null;
    try {
      ws.send('SECRET_WS_PAYLOAD');
    } catch (error) {
      caught = error;
    }
    expect(caught).toBe(sendError);
    let entry: NetworkItem | undefined = wsEntries(harness.readNetwork())[0];
    expect(entry?.ws?.sentMessages).toBe(0);
    expect(entry?.ws?.sentBytes).toBe(0);
    expect(entry?.ws?.state).toBe('open');

    // A native send() that throws (CONNECTING/CLOSING) is not counted either.
    const connecting = new Wrapped('ws://127.0.0.1:3000/connecting') as unknown as FakeWebSocket;
    let stateError: unknown = null;
    try {
      connecting.send('SECRET_WS_PAYLOAD');
    } catch (error) {
      stateError = error;
    }
    expect(stateError).toBeInstanceOf(Error);
    expect((stateError as Error).name).toBe('InvalidStateError');
    entry = wsEntries(harness.readNetwork()).find((item) => item.url.endsWith('/connecting'));
    expect(entry?.ws?.sentMessages).toBe(0);
    expect(entry?.ws?.sentBytes).toBe(0);

    // An invalid close() throws from the native method and leaves state open.
    const closeError = new Error('bad close code');
    FakeWebSocket.nextCloseError = closeError;
    let closeCaught: unknown = null;
    try {
      ws.close(1234);
    } catch (error) {
      closeCaught = error;
    }
    expect(closeCaught).toBe(closeError);
    entry = wsEntries(harness.readNetwork()).find((item) => item.url.endsWith('/fail'));
    expect(entry?.ws?.state).toBe('open');
    expect(entry?.pending).toBe(false);

    // close() while open → closing (pending, not failed), then unclean close → error.
    ws.close();
    entry = wsEntries(harness.readNetwork()).find((item) => item.url.endsWith('/fail'));
    expect(entry?.ws?.state).toBe('closing');
    expect(entry?.pending).toBe(true);
    expect(entry?.ok).toBe(false);
    expect(harness.readNetwork({ failedOnly: true }).entries).toEqual([]);
    ws.emitClose(1006, '', false);
    entry = wsEntries(harness.readNetwork()).find((item) => item.url.endsWith('/fail'));
    expect(entry?.ws?.state).toBe('error');
    expect(entry?.pending).toBe(false);
    expect(harness.readNetwork({ failedOnly: true }).entries).toHaveLength(1);

    // close() while connecting → closing; an unclean close before open is a failure.
    connecting.close();
    entry = wsEntries(harness.readNetwork()).find((item) => item.url.endsWith('/connecting'));
    expect(entry?.ws?.state).toBe('closing');
    expect(entry?.pending).toBe(true);
    expect(entry?.status).toBe(0);
    connecting.emitClose(1006, '', false);
    entry = wsEntries(harness.readNetwork()).find((item) => item.url.endsWith('/connecting'));
    expect(entry?.ws?.state).toBe('error');
    expect(entry?.status).toBe(0);
    expect(entry?.ok).toBe(false);
  });
});

describe('T94 browser_diag_script — ring, clear and kind compatibility', () => {
  it('shares the 250-entry network ring, updates a socket in place, clears and resets ids', async () => {
    const harness = createWsHarness();
    const Wrapped = harness.window.WebSocket;
    const ws = new Wrapped('ws://127.0.0.1:3000/live') as unknown as FakeWebSocket;
    ws.emitOpen();
    for (let i = 0; i < 50; i += 1) ws.send('x');
    let payload = harness.readNetwork();
    expect(payload.entries).toHaveLength(1);
    expect(wsEntries(payload)[0]?.ws?.sentMessages).toBe(50);
    expect(wsEntries(payload)[0]?.ws?.sentBytes).toBe(50);

    // A fetch entry lands in the same ring and has no `ws` key.
    await harness.window.fetch('http://127.0.0.1:3000/api?token=REDACTED');
    payload = harness.readNetwork();
    expect(payload.total).toBe(2);
    const fetchEntry = payload.entries.find((entry) => entry.kind === 'fetch');
    expect(fetchEntry).toBeDefined();
    expect('ws' in (fetchEntry as object)).toBe(false);
    expect(payload.entries.filter((entry) => entry.kind === 'websocket')).toHaveLength(1);

    // clear empties the ring; the next connection gets a new id/seq.
    expect(harness.clearNetwork()).toBe(2);
    payload = harness.readNetwork();
    expect(payload.total).toBe(0);
    expect(payload.entries).toEqual([]);
    const next = new Wrapped('ws://127.0.0.1:3000/next') as unknown as FakeWebSocket;
    next.emitOpen();
    payload = harness.readNetwork();
    expect(payload.entries).toHaveLength(1);
    expect(payload.entries[0]?.seq).toBe(3);
    expect(payload.entries[0]?.ws?.state).toBe('open');
  });

  it('evicts the oldest entry when the shared ring exceeds 250 and keeps one row per connection', () => {
    const harness = createWsHarness();
    const Wrapped = harness.window.WebSocket;
    for (let i = 1; i <= 251; i += 1) {
      new Wrapped(`ws://127.0.0.1:3000/s${i}`);
    }
    const payload = harness.readNetwork();
    expect(payload.total).toBe(250);
    expect(payload.dropped).toBe(1);
    expect(payload.entries).toHaveLength(250);
    expect(payload.entries[0]?.url).toBe('ws://127.0.0.1:3000/s2');
    expect(payload.entries[249]?.url).toBe('ws://127.0.0.1:3000/s251');
    expect(wsEntries(payload)).toHaveLength(250);
    expect(payload.errors).toBe(0);
  });
});
