(() => {
  'use strict';
  const record = (value) => value !== null && typeof value === 'object' &&
    Object.getPrototypeOf(value) === Object.prototype;
  const own = (value, key) => Object.prototype.hasOwnProperty.call(value, key);
  // Check structured clones directly, without an unbounded JSON stringify.
  // Reject cycles, transferable types, non-JSON values and oversized trees.
  function bounded(message, chars = 16384) {
    const seen = new Set();
    let nodes = 512;
    function visit(value, depth) {
      if (--nodes < 0 || depth > 12) return false;
      if (typeof value === 'string') return (chars -= value.length) >= 0;
      if (value === null || typeof value === 'boolean') return true;
      if (typeof value === 'number') return Number.isFinite(value);
      if (!record(value) && !Array.isArray(value)) return false;
      if (seen.has(value) || (Array.isArray(value) && value.length > nodes)) return false;
      seen.add(value);
      for (const key in value) {
        if (!own(value, key) || (chars -= key.length) < 0 || !visit(value[key], depth + 1)) return false;
      }
      return true;
    }
    return visit(message, 0);
  }
  const version = '2026-01-26';
  const raw = document.getElementById('payload');
  let payload = JSON.parse(raw.textContent);
  raw.textContent = '';
  raw.remove();
  const status = document.getElementById('status');
  const review = payload.review === true;
  const mode = document.getElementById('mode');
  const normal = review ? 'Review in chat · Offline' : 'Read-only · Offline';
  mode.textContent = normal;
  const frame = document.createElement('iframe');
  frame.title = review ? 'MCP App with chat review' : 'Read-only MCP App preview';
  frame.hidden = true;
  frame.setAttribute('sandbox', 'allow-scripts');
  frame.referrerPolicy = 'no-referrer';
  frame.setAttribute('allow', "camera 'none'; microphone 'none'; geolocation 'none'; " +
    "clipboard-read 'none'; clipboard-write 'none'; display-capture 'none'; fullscreen 'none'; payment 'none'");
  // The child has an opaque origin. Never accept a message from another
  // frame, the shell itself, a synthetic event or a replacement document.
  let state = 'new';
  let remaining = 192;
  const post = (message) => frame.contentWindow.postMessage({ jsonrpc: '2.0', ...message }, '*');
  const reject = (id, code, message) => post({ id, error: { code, message } });
  // This shell, never the sandbox, is evaluated by the native host. The
  // title is a wake-up containing only a local sequence number. The RPC
  // id and arbitrary app strings never appear in a script, title or URL.
  let serial = 0;
  let current = null;
  let pending = null;
  const waiting = [];
  let watchdog;
  const baseTitle = document.title;

  function pump() {
    if (state !== 'sent' || current || !waiting.length) return;
    // Preserve FIFO order between messages. Context updates and clears
    // must still reach the user while an earlier message awaits consent.
    const next = waiting.findIndex(item => !pending || !item.message);
    if (next < 0) return;
    current = waiting.splice(next, 1)[0];
    current.seq = ++serial;
    watchdog = setTimeout(close, 30000);
    document.title = baseTitle + ' · Review ' + current.seq;
  }
  function propose(id, method, params) {
    if (state !== 'sent') return reject(id, -32600, 'Initialize the view first.');
    const message = method === 'ui/message';
    const queued = waiting.filter(item => item.message === message).length;
    if (queued >= (message ? 8 : 4) || current?.id === id || pending?.id === id ||
        waiting.some(item => item.id === id)) {
      return reject(id, -32000, 'Finish the pending review first.');
    }
    if (params !== undefined && !record(params)) return reject(id, -32602, 'Invalid parameters.');
    waiting.push({ id, message, packet: { method, params: params ?? null } });
    pump();
  }
  if (review) {
    Object.defineProperty(window, '__tcReview', { value: Object.freeze({
      take(seq) {
        if (state !== 'sent' || current?.seq !== seq || !current.packet) return null;
        const packet = current.packet;
        current.packet = null;
        document.title = baseTitle;
        return packet;
      },
      finish(seq, code) {
        if (state !== 'sent') return;
        const item = pending?.seq === seq ? pending : current?.seq === seq ? current : null;
        if (!item) return;
        if (item === current) {
          clearTimeout(watchdog);
          current = null;
        } else pending = null;
        if (code === 1 && item.message) {
          pending = item;
        } else if (code < 0) {
          reject(item.id, code, code === -32602 ? 'Unsupported message or context.' : 'Review unavailable.');
        } else {
          post({ id: item.id, result: item.message ? { isError: code !== 0 } : {} });
        }
        if (item.message && code === 0) {
          // Starting a new turn retires this preview's owner. Settle any
          // still-queued requests before the native window disappears.
          state = 'finished';
          clearTimeout(watchdog);
          if (current) waiting.push(current);
          for (const rest of waiting) reject(rest.id, -32000, 'The chat has moved on.');
          current = null;
          waiting.length = 0;
          mode.textContent = 'Sent to chat';
          window.removeEventListener('message', receive);
          return;
        }
        mode.textContent = pending ? 'Message awaiting review in chat' : normal;
        pump();
      },
    }) });
  }
  const close = () => {
    clearTimeout(watchdog);
    if (review) document.title = baseTitle + ' · Closed';
    current = pending = null;
    waiting.length = 0;
    state = 'closed';
    payload = null;
    clearTimeout(timer);
    window.removeEventListener('message', receive);
    frame.remove();
    status.textContent = review ? 'This app closed. Reopen it to review new requests.' :
      'This app could not start in a read-only preview.';
    status.hidden = false;
  };
  const timer = setTimeout(close, 15000);
  function receive(event) {
    if (!event.isTrusted || event.source !== frame.contentWindow || event.origin !== 'null') return;
    if (--remaining < 0) {
      if (review) return close();
      window.removeEventListener('message', receive);
      return;
    }
    const data = event.data;
    if (event.ports.length || !record(data) ||
        data.jsonrpc !== '2.0' || typeof data.method !== 'string' ||
        own(data, 'result') || own(data, 'error')) return;
    const proposal = review && (data.method === 'ui/message' || data.method === 'ui/update-model-context');
    if (!bounded(data, proposal ? (data.method === 'ui/message' ? 1536 * 1024 : 48 * 1024) : 16384)) {
      if (proposal && (Number.isSafeInteger(data.id) || (typeof data.id === 'string' && data.id.length <= 128))) {
        reject(data.id, -32602, 'Invalid or oversized message or context.');
      }
      return;
    }
    if (!own(data, 'id')) {
      if (state !== 'ready' || data.method !== 'ui/notifications/initialized' ||
          (own(data, 'params') && !record(data.params))) return;
      state = 'sent';
      clearTimeout(timer);
      post({ method: 'ui/notifications/tool-input', params: { arguments: payload.input } });
      post({ method: 'ui/notifications/tool-result', params: payload.result });
      payload = null;
      status.hidden = true;
      frame.hidden = false;
      return;
    }
    const { id, method, params } = data;
    if (!(Number.isSafeInteger(id) || (typeof id === 'string' && id.length <= 128))) return;
    if (proposal) return propose(id, method, params);
    if (method !== 'ui/initialize') return reject(id, -32601, 'Unavailable in read-only preview.');
    if (state !== 'new') return reject(id, -32600, 'Already initialized.');
    if (!record(params) || params.protocolVersion !== version ||
        !record(params.appInfo) || typeof params.appInfo.name !== 'string' ||
        typeof params.appInfo.version !== 'string' || !record(params.appCapabilities)) {
      return reject(id, -32602, 'Unsupported initialization.');
    }
    state = 'ready';
    post({ id, result: {
      protocolVersion: version,
      hostInfo: { name: 'TruongCode', version: payload.version },
      hostCapabilities: { ...(review ? {
        message: { text: {}, image: {} },
        updateModelContext: { text: {}, structuredContent: {} },
      } : {}), sandbox: { permissions: {}, csp: {
        connectDomains: [], resourceDomains: [], frameDomains: [], baseUriDomains: [],
      } } },
      hostContext: { theme: 'dark', displayMode: 'inline', availableDisplayModes: ['inline'], platform: 'desktop' },
    } });
  }
  // A WindowProxy survives frame navigation. Revoke the channel if
  // srcdoc is ever replaced, even by another opaque-origin document.
  frame.addEventListener('load', () => {
    frame.addEventListener('load', close, { once: true });
  }, { once: true });
  window.addEventListener('message', receive);
  window.addEventListener('pagehide', close, { once: true });
  // Only this srcdoc assignment interprets server HTML. None of it enters
  // the shell DOM, a native command, a URL, or a script string.
  frame.srcdoc = '<!doctype html><meta charset="utf-8"><script>' + payload.guard +
    '<\/script>' + payload.html;
  delete payload.html;
  delete payload.guard;
  document.body.appendChild(frame);
})();
