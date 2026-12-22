(() => {
  'use strict';
  const record = (value) => value !== null && typeof value === 'object' &&
    Object.getPrototypeOf(value) === Object.prototype;
  const own = (value, key) => Object.prototype.hasOwnProperty.call(value, key);
  // Check structured clones directly, without an unbounded JSON stringify.
  // Reject cycles, transferable types, non-JSON values and oversized trees.
  function bounded(message) {
    const seen = new Set();
    let nodes = 512;
    let chars = 16384;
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
  const frame = document.createElement('iframe');
  frame.title = 'Read-only MCP App preview';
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
  const close = () => {
    state = 'closed';
    payload = null;
    clearTimeout(timer);
    window.removeEventListener('message', receive);
    frame.remove();
    status.textContent = 'This app could not start in a read-only preview.';
    status.hidden = false;
  };
  const timer = setTimeout(close, 15000);
  function receive(event) {
    if (!event.isTrusted || event.source !== frame.contentWindow || event.origin !== 'null') return;
    if (--remaining < 0) {
      window.removeEventListener('message', receive);
      return;
    }
    const data = event.data;
    if (event.ports.length || !record(data) || !bounded(data) ||
        data.jsonrpc !== '2.0' || typeof data.method !== 'string' ||
        own(data, 'result') || own(data, 'error')) return;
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
      hostCapabilities: { sandbox: { permissions: {}, csp: {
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
