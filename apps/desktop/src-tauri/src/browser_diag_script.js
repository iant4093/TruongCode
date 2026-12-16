/* TruongCode browser diagnostics instrumentation (T76).
 *
 * Installed by the host as a child-webview initialization script (document
 * start, before any page script) and re-evaluated after load as a fallback.
 * Self-contained, no imports, no DOM/HTML writes; never throws into the page.
 *
 * Captures, per document:
 *   - console.log/info/warn/error/debug (bounded ring, 400 entries),
 *   - uncaught `error` events and `unhandledrejection` (level `exception`),
 *   - fetch + XMLHttpRequest calls (bounded ring, 250 entries): method, URL,
 *     status, ok, duration, size, errors; request/response bodies and headers
 *     are never stored (size only from Content-Length or a capped clone read),
 *   - failed subresources (`img`/`script`/`link`/media capture-phase error).
 *
 * Stored URLs strip credentials, the fragment, and token-like query values;
 * text has control characters escaped and is length-capped. Nothing here is
 * trusted by the host: `browser_diag.rs` re-validates, re-redacts and bounds
 * every field it reads back.
 */
(() => {
  'use strict';
  try {
    const previous = window.__tcDiag;
    if (previous && previous.installed === true) return;
  } catch (_) {
    return;
  }

  const VERSION = 1;
  const MAX_CONSOLE = 400;
  const MAX_NETWORK = 250;
  const MAX_TEXT = 2000;
  const MAX_STACK = 1500;
  const MAX_URL = 2048;
  const MAX_ARGS = 20;
  const MAX_DEPTH = 3;
  const MAX_KEYS = 20;
  const MAX_ARRAY = 20;
  const MAX_ERROR = 300;
  const SIZE_READ_CAP = 65536;
  const SIZE_READ_TIMEOUT_MS = 1500;

  const stringify = JSON.stringify;
  const UrlCtor = typeof URL === 'function' ? URL : null;
  const BlobCtor = typeof Blob === 'function' ? Blob : null;
  const setTimeoutFn = typeof setTimeout === 'function' ? setTimeout : null;
  const clearTimeoutFn = typeof clearTimeout === 'function' ? clearTimeout : null;
  const slice = Array.prototype.slice;
  const promiseThen = typeof Promise === 'function' ? Promise.prototype.then : null;

  const consoleBuf = [];
  const networkBuf = [];
  const counters = {
    consoleSeq: 0,
    networkSeq: 0,
    droppedConsole: 0,
    droppedNetwork: 0,
  };
  const now = () => Date.now();

  // -- text / value helpers -------------------------------------------------

  const cleanText = (value, max) => {
    let text;
    try {
      text = value === null || value === undefined ? '' : String(value);
    } catch (_) {
      return '[unprintable]';
    }
    text = text.replace(/\r\n?/g, '\n');
    text = text.replace(
      /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F-\u009F\u2028\u2029]/g,
      (ch) => '\\u' + ('0000' + ch.charCodeAt(0).toString(16)).slice(-4),
    );
    if (text.length > max) text = text.slice(0, Math.max(0, max - 1)) + '…';
    return text;
  };

  const cleanLabel = (value) => {
    let text = '';
    try {
      text = String(value === null || value === undefined ? '' : value).toLowerCase();
    } catch (_) {
      return 'other';
    }
    text = text.replace(/[^a-z0-9_-]/g, '').slice(0, 24);
    return text || 'other';
  };

  const stackOf = (value) => {
    try {
      if (value && typeof value === 'object' && typeof value.stack === 'string') {
        return cleanText(value.stack, MAX_STACK);
      }
    } catch (_) {}
    return '';
  };

  const fmt = (value, depth, seen) => {
    try {
      if (value === null) return 'null';
      if (value === undefined) return 'undefined';
      const type = typeof value;
      if (type === 'string') {
        return stringify(value.length > 400 ? value.slice(0, 400) + '…' : value);
      }
      if (type === 'number' || type === 'boolean' || type === 'bigint') return String(value);
      if (type === 'symbol') return String(value);
      if (type === 'function') return '[Function ' + (value.name || 'anonymous') + ']';
      if (value instanceof Error) {
        const head = String(value.name || 'Error') + ': ' + String(value.message == null ? '' : value.message);
        return head.length > 500 ? head.slice(0, 500) + '…' : head;
      }
      if (typeof Node !== 'undefined' && value instanceof Node) {
        const tag = String(value.nodeName || value.tagName || 'Node').toLowerCase();
        return tag === '#text' ? '[Text]' : '<' + tag + '>';
      }
      if (seen.has(value)) return '[Circular]';
      if (depth >= MAX_DEPTH) return Array.isArray(value) ? '[Array]' : '[Object]';
      seen.add(value);
      try {
        if (Array.isArray(value)) {
          const items = [];
          const count = Math.min(value.length, MAX_ARRAY);
          for (let i = 0; i < count; i += 1) items.push(fmt(value[i], depth + 1, seen));
          if (value.length > count) items.push('… ' + (value.length - count) + ' more');
          return '[' + items.join(', ') + ']';
        }
        if (typeof Map === 'function' && value instanceof Map) {
          const items = [];
          let count = 0;
          for (const pair of value) {
            if (count >= MAX_ARRAY) break;
            items.push(fmt(pair[0], depth + 1, seen) + ' => ' + fmt(pair[1], depth + 1, seen));
            count += 1;
          }
          if (value.size > count) items.push('… ' + (value.size - count) + ' more');
          return 'Map(' + items.join(', ') + ')';
        }
        if (typeof Set === 'function' && value instanceof Set) {
          const items = [];
          let count = 0;
          for (const item of value) {
            if (count >= MAX_ARRAY) break;
            items.push(fmt(item, depth + 1, seen));
            count += 1;
          }
          if (value.size > count) items.push('… ' + (value.size - count) + ' more');
          return 'Set(' + items.join(', ') + ')';
        }
        if (typeof Window === 'function' && value instanceof Window) return '[Window]';
        if (typeof Document === 'function' && value instanceof Document) return '[Document]';
        let keys;
        try {
          keys = Object.keys(value);
        } catch (_) {
          return '[Object]';
        }
        const parts = [];
        const count = Math.min(keys.length, MAX_KEYS);
        for (let i = 0; i < count; i += 1) {
          const key = keys[i];
          let child;
          try {
            child = value[key];
          } catch (_) {
            child = '[Throws]';
          }
          parts.push(key + ': ' + fmt(child, depth + 1, seen));
        }
        if (keys.length > count) parts.push('… ' + (keys.length - count) + ' more');
        return '{' + parts.join(', ') + '}';
      } finally {
        seen.delete(value);
      }
    } catch (_) {
      return '[Unserializable]';
    }
  };

  const formatConsoleArgs = (args) => {
    const parts = [];
    let stack = '';
    let limit = 0;
    let total = 0;
    try {
      total = args.length;
      limit = Math.min(total, MAX_ARGS);
    } catch (_) {}
    for (let i = 0; i < limit; i += 1) {
      let arg;
      try {
        arg = args[i];
      } catch (_) {
        arg = '[Unreadable]';
      }
      let piece;
      if (typeof arg === 'string') piece = arg;
      else piece = fmt(arg, 0, new WeakSet());
      parts.push(piece);
      if (i === 0) stack = stackOf(arg);
    }
    if (total > limit) parts.push('… ' + (total - limit) + ' more args');
    return { text: parts.join(' '), stack: stack };
  };

  // -- URL redaction --------------------------------------------------------

  const SENSITIVE_NAME = /(token|secret|password|passwd|authorization|api[-_]?key|apikey|access[-_]?key|session|signature|credential)/i;
  const sensitiveName = (name) => {
    let lower = '';
    try {
      lower = String(name === null || name === undefined ? '' : name).toLowerCase();
    } catch (_) {
      return false;
    }
    if (!lower) return false;
    if (SENSITIVE_NAME.test(lower)) return true;
    return lower === 'auth' || lower === 'key' || lower === 'code' || lower === 'sig';
  };
  const clipUrl = (url) => (url.length > MAX_URL ? url.slice(0, MAX_URL - 1) + '…' : url);
  const redactLoose = (text) => {
    let out = text.replace(/\/\/[^/@\s]+@/g, '//');
    out = out.replace(/([?&])([^=&#]+)=([^&#]*)/g, (match, sep, name, _value) => {
      let decoded = name;
      try {
        decoded = decodeURIComponent(name);
      } catch (_) {}
      return sensitiveName(decoded) ? sep + name + '=REDACTED' : match;
    });
    return out.replace(/#.*$/, '');
  };
  const sanitizeUrl = (raw) => {
    let text;
    try {
      text = String(raw === null || raw === undefined ? '' : raw).trim();
    } catch (_) {
      return '';
    }
    if (!text) return '';
    if (/^data:/i.test(text)) return 'data:[omitted]';
    try {
      if (UrlCtor) {
        const base =
          typeof location !== 'undefined' && location && location.href ? location.href : undefined;
        const parsed = new UrlCtor(text, base);
        if (parsed.username || parsed.password) {
          parsed.username = '';
          parsed.password = '';
        }
        const names = [];
        try {
          for (const name of parsed.searchParams.keys()) names.push(name);
        } catch (_) {}
        for (let i = 0; i < names.length; i += 1) {
          if (sensitiveName(names[i])) {
            try {
              parsed.searchParams.set(names[i], 'REDACTED');
            } catch (_) {}
          }
        }
        parsed.hash = '';
        return clipUrl(parsed.href);
      }
    } catch (_) {}
    return clipUrl(redactLoose(text));
  };

  // -- console capture ------------------------------------------------------

  const pushConsole = (level, text, extras) => {
    try {
      counters.consoleSeq += 1;
      const seq = counters.consoleSeq;
      const entry = {
        id: 'c' + seq,
        seq: seq,
        level: level,
        text: cleanText(text, MAX_TEXT),
        timestamp: now(),
      };
      if (extras) {
        if (extras.stack) {
          const stack = cleanText(extras.stack, MAX_STACK);
          if (stack) entry.stack = stack;
        }
        if (extras.source) {
          const source = cleanText(extras.source, MAX_URL);
          if (source) entry.source = source;
        }
        if (extras.line) entry.line = extras.line;
        if (extras.column) entry.column = extras.column;
      }
      consoleBuf.push(entry);
      while (consoleBuf.length > MAX_CONSOLE) {
        consoleBuf.shift();
        counters.droppedConsole += 1;
      }
      return entry;
    } catch (_) {
      return null;
    }
  };

  const levels = ['log', 'info', 'warn', 'error', 'debug'];
  for (let i = 0; i < levels.length; i += 1) {
    const level = levels[i];
    try {
      const original = console[level];
      if (typeof original !== 'function') continue;
      console[level] = function () {
        try {
          const formatted = formatConsoleArgs(slice.call(arguments));
          pushConsole(level, formatted.text, { stack: formatted.stack });
        } catch (_) {}
        return original.apply(this, arguments);
      };
    } catch (_) {}
  }

  const errorMessage = (value) => {
    try {
      if (!value) return '';
      if (typeof value === 'string') return value;
      const name = value.name ? String(value.name) : '';
      const message = value.message ? String(value.message) : '';
      if (name && message) return name + ': ' + message;
      return name || message || '';
    } catch (_) {
      return '';
    }
  };

  try {
    window.addEventListener(
      'error',
      function (event) {
        try {
          const target = event && event.target;
          if (target && target !== window && target.nodeType === 1 && target.tagName) {
            const tag = String(target.tagName).toLowerCase();
            let url = '';
            try {
              url = String(target.currentSrc || target.src || target.href || '');
            } catch (_) {}
            if (url) {
              const resourceType =
                tag === 'img'
                  ? 'image'
                  : tag === 'script'
                    ? 'script'
                    : tag === 'link'
                      ? 'stylesheet'
                      : tag === 'video' || tag === 'audio' || tag === 'source'
                        ? 'media'
                        : tag;
              recordResourceFailure(url, resourceType);
            }
            return;
          }
          const err = event && event.error;
          let base = '';
          try {
            if (err) base = errorMessage(err) || (event && typeof event.message === 'string' ? event.message : '');
            else if (event && typeof event.message === 'string') base = event.message;
          } catch (_) {}
          if (!base) base = 'Uncaught error';
          const text = /^uncaught/i.test(base) ? base : 'Uncaught ' + base;
          let source = '';
          let line = 0;
          let column = 0;
          try {
            if (event && typeof event.filename === 'string') source = sanitizeUrl(event.filename);
            if (!source && err && typeof location !== 'undefined' && location && location.href) {
              source = sanitizeUrl(location.href);
            }
            line = event && typeof event.lineno === 'number' ? Math.max(0, Math.min(4294967295, Math.floor(event.lineno))) : 0;
            column = event && typeof event.colno === 'number' ? Math.max(0, Math.min(4294967295, Math.floor(event.colno))) : 0;
          } catch (_) {}
          pushConsole('exception', text, { stack: stackOf(err), source: source, line: line, column: column });
        } catch (_) {}
      },
      true,
    );

    window.addEventListener('unhandledrejection', function (event) {
      try {
        const reason = event ? event.reason : undefined;
        // Host noise, not page code: Tauri's notification-plugin init script
        // runs in every webview and calls `is_permission_granted`. The child
        // browser webview is deliberately outside the capability scope, so
        // that call rejects with a Tauri ACL error on every page. Ignore just
        // that known rejection; real page rejections are still captured.
        try {
          const detail = reason instanceof Error ? String(reason.message || '') : String(reason || '');
          if (
            detail.indexOf('plugin:notification|is_permission_granted') !== -1 &&
            detail.indexOf('not allowed by ACL') !== -1
          ) {
            return;
          }
        } catch (_) {}
        let text = 'Unhandled promise rejection';
        let stack = '';
        if (reason instanceof Error) {
          const detail = errorMessage(reason);
          text += detail ? ': ' + detail : '';
          stack = stackOf(reason);
        } else if (typeof reason === 'string') {
          text += ': ' + reason;
        } else {
          text += ': ' + fmt(reason, 0, new WeakSet());
        }
        pushConsole('exception', text, { stack: stack });
      } catch (_) {}
    });
  } catch (_) {}

  // -- network capture ------------------------------------------------------

  const methodName = (raw) => {
    let text = 'GET';
    try {
      text = String(raw === null || raw === undefined || raw === '' ? 'GET' : raw).trim().toUpperCase();
    } catch (_) {}
    text = text.replace(/[^A-Z0-9_-]/g, '').slice(0, 16);
    return text || 'GET';
  };

  const startNetwork = (kind, method, url) => {
    counters.networkSeq += 1;
    const seq = counters.networkSeq;
    const entry = {
      id: 'n' + seq,
      seq: seq,
      kind: kind,
      method: methodName(method),
      url: sanitizeUrl(url),
      status: 0,
      ok: false,
      durationMs: 0,
      sizeBytes: 0,
      startedAt: now(),
      pending: true,
    };
    networkBuf.push(entry);
    while (networkBuf.length > MAX_NETWORK) {
      networkBuf.shift();
      counters.droppedNetwork += 1;
    }
    return entry;
  };

  const finishNetwork = (entry, patch) => {
    if (!entry) return;
    try {
      const patchObj = patch || {};
      let status = 0;
      try {
        if (typeof patchObj.status === 'number' && isFinite(patchObj.status)) {
          status = Math.max(0, Math.min(999, Math.round(patchObj.status)));
        }
      } catch (_) {}
      entry.status = status;
      entry.ok = status >= 200 && status < 300;
      entry.pending = false;
      entry.durationMs = Math.max(0, now() - entry.startedAt);
      if (typeof patchObj.sizeBytes === 'number' && isFinite(patchObj.sizeBytes)) {
        entry.sizeBytes = Math.max(0, Math.min(1000000000, Math.round(patchObj.sizeBytes)));
      }
      if (patchObj.error) entry.error = cleanText(patchObj.error, MAX_ERROR);
    } catch (_) {}
  };

  const failureText = (error) => {
    try {
      if (!error) return 'Network error';
      if (typeof error === 'string') return error;
      const name = error.name ? String(error.name) : '';
      const message = error.message ? String(error.message) : '';
      if (name && message) return name + ': ' + message;
      if (name) return name;
      if (message) return message;
      return String(error);
    } catch (_) {
      return 'Network error';
    }
  };

  function recordResourceFailure(url, resourceType) {
    try {
      const target = sanitizeUrl(url);
      if (!target) return;
      counters.networkSeq += 1;
      const seq = counters.networkSeq;
      const label = cleanLabel(resourceType);
      const entry = {
        id: 'n' + seq,
        seq: seq,
        kind: 'resource',
        method: 'GET',
        url: target,
        status: 0,
        ok: false,
        durationMs: 0,
        sizeBytes: 0,
        startedAt: now(),
        pending: false,
        resourceType: label,
        error: cleanText('Resource failed to load (' + label + ')', MAX_ERROR),
      };
      networkBuf.push(entry);
      while (networkBuf.length > MAX_NETWORK) {
        networkBuf.shift();
        counters.droppedNetwork += 1;
      }
    } catch (_) {}
  }

  const measureFetchSize = (entry, response) => {
    try {
      const headers = response && response.headers;
      const contentLength =
        headers && typeof headers.get === 'function' ? headers.get('content-length') : null;
      if (contentLength !== null && contentLength !== undefined && contentLength !== '') {
        const length = Number(contentLength);
        if (isFinite(length) && length >= 0) {
          entry.sizeBytes = Math.floor(Math.min(length, 1000000000));
          return;
        }
      }
      if (!response || response.status === 204 || response.status === 304) return;
      const contentType = String(
        (headers && typeof headers.get === 'function' && headers.get('content-type')) || '',
      );
      if (
        !/^(text\/|application\/(json|javascript|xml|x-www-form-urlencoded|.*\+json|.*\+xml))/i.test(
          contentType,
        )
      ) {
        return;
      }
      if (/event-stream/i.test(contentType)) return;
      if (
        typeof response.clone !== 'function' ||
        !response.body ||
        typeof response.body.getReader !== 'function'
      ) {
        return;
      }
      // Read a clone only to measure size (no body text is kept anywhere).
      const reader = response.clone().body.getReader();
      let total = 0;
      let finished = false;
      let timer = null;
      const settle = (capped) => {
        if (timer !== null && clearTimeoutFn) clearTimeoutFn(timer);
        timer = null;
        try {
          entry.sizeBytes = Math.min(total, 1000000000);
          if (capped) entry.sizeCapped = true;
        } catch (_) {}
      };
      const stopEarly = () => {
        if (finished) return;
        finished = true;
        try {
          const cancelled = reader.cancel();
          if (cancelled && typeof cancelled.catch === 'function') cancelled.catch(function () {});
        } catch (_) {}
        settle(true);
      };
      if (setTimeoutFn) timer = setTimeoutFn(stopEarly, SIZE_READ_TIMEOUT_MS);
      const pump = () => {
        if (finished) return;
        reader.read().then(
          function (chunk) {
            if (finished) return;
            if (!chunk || chunk.done) {
              finished = true;
              settle(false);
              return;
            }
            const value = chunk.value;
            if (value && typeof value.byteLength === 'number') total += value.byteLength;
            else if (typeof value === 'string') total += value.length;
            if (total >= SIZE_READ_CAP) {
              stopEarly();
              return;
            }
            pump();
          },
          function () {
            if (finished) return;
            finished = true;
            settle(true);
          },
        );
      };
      pump();
    } catch (_) {}
  };

  try {
    const nativeFetch = window.fetch;
    if (typeof nativeFetch === 'function') {
      window.fetch = function (input, init) {
        let entry = null;
        try {
          let url = '';
          let method = 'GET';
          if (typeof input === 'string') {
            url = input;
          } else if (input && typeof input === 'object') {
            if (typeof input.url === 'string') {
              url = input.url;
              if (typeof input.method === 'string') method = input.method;
            } else if (UrlCtor && input instanceof UrlCtor) {
              url = input.href;
            }
          }
          if (init && typeof init === 'object' && typeof init.method === 'string' && init.method) {
            method = init.method;
          }
          entry = startNetwork('fetch', method, url);
        } catch (_) {
          entry = null;
        }
        let promise;
        try {
          promise = nativeFetch.apply(this, arguments);
        } catch (error) {
          finishNetwork(entry, { status: 0, error: failureText(error) });
          throw error;
        }
        try {
          if (promise && typeof promise.then === 'function') {
            const onResponse = function (response) {
              try {
                let status = 0;
                try {
                  status = Number(response && response.status) || 0;
                } catch (_) {}
                finishNetwork(entry, { status: status });
                measureFetchSize(entry, response);
              } catch (error) {
                finishNetwork(entry, { status: 0, error: failureText(error) });
              }
            };
            const onFailure = function (error) {
              finishNetwork(entry, { status: 0, error: failureText(error) });
            };
            if (promiseThen) promiseThen.call(promise, onResponse, onFailure);
            else promise.then(onResponse, onFailure);
          }
        } catch (_) {}
        return promise;
      };
    }
  } catch (_) {}

  try {
    const XHR = window.XMLHttpRequest;
    if (
      XHR &&
      XHR.prototype &&
      typeof XHR.prototype.open === 'function' &&
      typeof XHR.prototype.send === 'function'
    ) {
      const nativeOpen = XHR.prototype.open;
      const nativeSend = XHR.prototype.send;
      const xhrMeta = new WeakMap();
      XHR.prototype.open = function (method, url) {
        try {
          let target = '';
          try {
            if (typeof url === 'string') target = url;
            else if (url && typeof url.href === 'string') target = url.href;
            else target = String(url === null || url === undefined ? '' : url);
          } catch (_) {}
          xhrMeta.set(this, { method: methodName(method), url: target });
        } catch (_) {}
        return nativeOpen.apply(this, arguments);
      };
      XHR.prototype.send = function () {
        let entry = null;
        let settled = false;
        const xhr = this;
        const finalize = (errorText) => {
          if (settled || !entry) return;
          settled = true;
          try {
            let status = 0;
            try {
              status = Number(xhr.status) || 0;
            } catch (_) {}
            let size = 0;
            try {
              const lengthHeader =
                typeof xhr.getResponseHeader === 'function'
                  ? xhr.getResponseHeader('content-length')
                  : null;
              if (lengthHeader !== null && lengthHeader !== undefined && lengthHeader !== '') {
                const parsed = Number(lengthHeader);
                if (isFinite(parsed) && parsed >= 0) size = Math.floor(Math.min(parsed, 1000000000));
              } else if (!xhr.responseType || xhr.responseType === 'text') {
                if (typeof xhr.responseText === 'string') {
                  size = BlobCtor ? new BlobCtor([xhr.responseText]).size : xhr.responseText.length;
                }
              } else if (xhr.responseType === 'json' && xhr.response !== null && xhr.response !== undefined) {
                const text = stringify(xhr.response);
                size = BlobCtor ? new BlobCtor([text]).size : text.length;
              }
            } catch (_) {}
            let error = errorText || (entry && entry.error) || '';
            if (!error && status === 0) error = 'Network error';
            finishNetwork(entry, { status: status, sizeBytes: size, error: error });
          } catch (_) {
            finishNetwork(entry, { status: 0, error: 'Network error' });
          }
        };
        try {
          const meta = xhrMeta.get(xhr) || { method: 'GET', url: '' };
          entry = startNetwork('xhr', meta.method, meta.url);
          try {
            xhr.addEventListener(
              'error',
              function () {
                if (entry) entry.error = 'Network error';
              },
              { once: true },
            );
            xhr.addEventListener(
              'timeout',
              function () {
                if (entry) entry.error = 'Request timed out';
              },
              { once: true },
            );
            xhr.addEventListener(
              'abort',
              function () {
                if (entry) entry.error = 'Request aborted';
              },
              { once: true },
            );
            xhr.addEventListener(
              'loadend',
              function () {
                finalize('');
              },
              { once: true },
            );
          } catch (_) {}
          const result = nativeSend.apply(this, arguments);
          try {
            // Synchronous XHR completes before send() returns and may not dispatch events.
            if (xhr.readyState === 4) finalize('');
          } catch (_) {}
          return result;
        } catch (error) {
          finalize(failureText(error));
          throw error;
        }
      };
    }
  } catch (_) {}

  // -- read / clear API -----------------------------------------------------

  const readBuffer = (options) => {
    const opts = options && typeof options === 'object' ? options : {};
    const kind = opts.kind === 'network' ? 'network' : 'console';
    const buf = kind === 'network' ? networkBuf : consoleBuf;
    const max = kind === 'network' ? MAX_NETWORK : MAX_CONSOLE;
    let pageUrl = '';
    let pageTitle = '';
    try {
      pageUrl = sanitizeUrl(String((typeof location !== 'undefined' && location && location.href) || ''));
      pageTitle = cleanText(typeof document !== 'undefined' ? document.title : '', 300);
    } catch (_) {}
    const result = {
      available: true,
      kind: kind,
      pageUrl: pageUrl,
      pageTitle: pageTitle,
      total: buf.length,
      matched: 0,
      errors: 0,
      dropped: 0,
      cleared: 0,
      entries: [],
    };
    if (opts.clear === true) {
      const cleared = buf.length;
      buf.length = 0;
      if (kind === 'network') counters.droppedNetwork = 0;
      else counters.droppedConsole = 0;
      result.total = 0;
      result.cleared = cleared;
      return result;
    }
    let limit = max;
    try {
      if (typeof opts.limit === 'number' && isFinite(opts.limit)) {
        limit = Math.max(1, Math.min(max, Math.floor(opts.limit)));
      }
    } catch (_) {}
    let errors = 0;
    const selected = [];
    if (kind === 'console') {
      let wanted = '';
      try {
        wanted =
          typeof opts.level === 'string' ? opts.level.trim().toLowerCase() : '';
      } catch (_) {}
      if (
        wanted !== 'log' &&
        wanted !== 'info' &&
        wanted !== 'warn' &&
        wanted !== 'error' &&
        wanted !== 'debug' &&
        wanted !== 'exception'
      ) {
        wanted = '';
      }
      for (let i = 0; i < buf.length; i += 1) {
        const entry = buf[i];
        if (!entry) continue;
        if (entry.level === 'error' || entry.level === 'exception') errors += 1;
        if (wanted && entry.level !== wanted) continue;
        selected.push(entry);
      }
    } else {
      const failedOnly = opts.failedOnly === true;
      for (let i = 0; i < buf.length; i += 1) {
        const entry = buf[i];
        if (!entry) continue;
        if (!entry.pending && !entry.ok) errors += 1;
        if (failedOnly && (entry.pending || entry.ok)) continue;
        selected.push(entry);
      }
    }
    result.errors = errors;
    result.matched = selected.length;
    result.dropped = kind === 'network' ? counters.droppedNetwork : counters.droppedConsole;
    const start = Math.max(0, selected.length - limit);
    result.entries = selected.slice(start);
    return result;
  };

  const api = {
    installed: true,
    version: VERSION,
    read: function (options) {
      try {
        return stringify(readBuffer(options));
      } catch (_) {
        return '{"available":false,"entries":[]}';
      }
    },
    clear: function (kind) {
      try {
        return readBuffer({ kind: kind, clear: true, limit: 1 }).cleared || 0;
      } catch (_) {
        return 0;
      }
    },
  };
  try {
    Object.freeze(api);
  } catch (_) {}
  try {
    Object.defineProperty(window, '__tcDiag', {
      value: api,
      writable: false,
      configurable: false,
      enumerable: false,
    });
  } catch (_) {
    try {
      window.__tcDiag = api;
    } catch (_) {}
  }
})();
