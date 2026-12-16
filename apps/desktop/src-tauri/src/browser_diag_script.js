/* TruongCode browser diagnostics instrumentation (T76, T88 bodies, T94 WebSocket).
 *
 * Installed by the host as a child-webview initialization script (document
 * start, before any page script) and re-evaluated after load as a fallback.
 * Self-contained, no imports, no DOM/HTML writes; never throws into the page.
 *
 * Captures, per document:
 *   - console.log/info/warn/error/debug (bounded ring, 400 entries),
 *   - uncaught `error` events and `unhandledrejection` (level `exception`),
 *   - fetch + XMLHttpRequest calls (bounded ring, 250 entries): method, URL,
 *     status, ok, duration, size, errors; request headers/body and response
 *     headers are never stored. T88 adds a BOUNDED, text-like response-body
 *     snippet (max 2,000 chars / 2 KiB raw bytes) read from a fetch clone or
 *     `xhr.responseText` (or JSON response), with best-effort redaction of
 *     token patterns and sensitive JSON keys. Binary/media/streaming bodies
 *     are skipped, bodies over 512 KiB are never read, and the snippet is
 *     only returned when the caller passes `includeBodies: true`,
 *   - failed subresources (`img`/`script`/`link`/media capture-phase error),
 *   - WebSocket connections (T94, same 250-entry network ring, one entry per
 *     connection): open/send/receive/close/error state, message counts and
 *     payload byte sizes, close code/reason and duration. Message payloads
 *     (text or binary) are NEVER stored — only their byte length is measured;
 *     `close()`/`send()` wrap the native methods and rethrow unchanged.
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

  const VERSION = 3;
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
  // T94 WebSocket metadata: counts/bytes are clamped, close reasons are
  // control-escaped and single-line-capped, subprotocols are label-filtered.
  const MAX_WS_REASON = 200;
  const MAX_WS_PROTOCOL = 64;
  const MAX_WS_MESSAGES = 1000000;
  const MAX_WS_BYTES = 1000000000;
  const WS_ERR_GENERIC = 'WebSocket error';
  const WS_ERR_ABNORMAL = 'WebSocket closed abnormally';
  const WS_ERR_FAILED = 'WebSocket construction failed';
  const SIZE_READ_CAP = 65536;
  const SIZE_READ_TIMEOUT_MS = 1500;
  // T88 response-body snippets: bounded, text-like only, opt-in on read.
  const MAX_BODY_CHARS = 2000;
  const MAX_BODY_BYTES = 2048;
  const MAX_BODY_SOURCE_BYTES = 524288;
  const BODY_READ_TIMEOUT_MS = 1500;
  const BODY_SKIP_REASONS = [
    'not-text',
    'too-large',
    'streaming',
    'empty',
    'timeout',
    'unreadable',
    'error',
  ];
  const TextDecoderCtor = typeof TextDecoder === 'function' ? TextDecoder : null;
  const TextEncoderCtor = typeof TextEncoder === 'function' ? TextEncoder : null;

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

  // -- response body snippets (T88) ----------------------------------------
  //
  // Captured from a fetch `response.clone()` stream (at most 2 KiB raw read)
  // or from XHR text/JSON once `loadend` fires. Only text-like content types
  // qualify; event streams, media, binary and over-512-KiB bodies are skipped.
  // The snippet is best-effort redacted here AND re-validated/redacted by the
  // host (`browser_diag.rs`), and is only included in `read()` output when
  // `includeBodies: true` is requested. Never throws into page code.

  const utf8Length = (text) => {
    try {
      if (TextEncoderCtor) return new TextEncoderCtor().encode(text).length;
      if (BlobCtor) return new BlobCtor([text]).size;
      return text.length;
    } catch (_) {
      return text.length;
    }
  };

  const stripAnsiText = (text) => {
    try {
      return String(text)
        .replace(/\u001b\[[0-?]*[ -/]*[@-~]/g, '')
        .replace(/\u001b\][^\u0007]*(?:\u0007|\u001b\\)/g, '')
        .replace(/[\u001b\u009b]/g, '');
    } catch (_) {
      return String(text);
    }
  };

  const normalizeContentType = (raw) => {
    let text = '';
    try {
      text = String(raw === null || raw === undefined ? '' : raw);
    } catch (_) {
      return '';
    }
    text = text.split(';')[0].trim().toLowerCase();
    text = text.replace(/[\u0000-\u001f\u007f-\u009f\s]/g, '').slice(0, 100);
    return /^[a-z0-9][a-z0-9.+-]*\/[a-z0-9][a-z0-9.+-]*$/.test(text) ? text : '';
  };

  const isTextLikeContentType = (contentType) => {
    if (!contentType) return false;
    if (/event-stream/i.test(contentType)) return false;
    return (
      /^text\//.test(contentType) ||
      /^application\/(json|javascript|xml|x-www-form-urlencoded)$/.test(contentType) ||
      /\+json$/.test(contentType) ||
      /\+xml$/.test(contentType)
    );
  };

  const BODY_SENSITIVE_KEY = /(token|secret|password|passwd|authorization|api[-_]?key|apikey|access[-_]?key|accesskey|credential|cookie|session|signature)/i;
  const sensitiveBodyKey = (name) => {
    let lower = '';
    try {
      lower = String(name === null || name === undefined ? '' : name).toLowerCase();
    } catch (_) {
      return false;
    }
    if (!lower) return false;
    if (BODY_SENSITIVE_KEY.test(lower)) return true;
    return lower === 'auth' || lower === 'key' || lower === 'code' || lower === 'sig';
  };

  const redactTokenPatterns = (text) => {
    let out = String(text);
    try {
      out = out.replace(
        /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)/g,
        '[REDACTED PRIVATE KEY]',
      );
      out = out.replace(/\bBearer\s+[A-Za-z0-9._~+\/=-]{8,}/gi, 'Bearer REDACTED');
      out = out.replace(/\bBasic\s+[A-Za-z0-9+\/]{12,}={0,2}/gi, 'Basic REDACTED');
      out = out.replace(
        /\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}/g,
        'REDACTED',
      );
      out = out.replace(/\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{12,}/g, 'REDACTED');
      out = out.replace(/\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{12,}/g, 'REDACTED');
      out = out.replace(
        /\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})/g,
        'REDACTED',
      );
      out = out.replace(/\bAKIA[0-9A-Z]{16}\b/g, 'REDACTED');
      out = out.replace(/\bAIza[0-9A-Za-z_-]{20,}/g, 'REDACTED');
      out = out.replace(/\bxox[baprs]-[A-Za-z0-9-]{10,}/g, 'REDACTED');
      out = out.replace(/\bglpat-[A-Za-z0-9_-]{16,}/g, 'REDACTED');
      out = out.replace(/\bnpm_[A-Za-z0-9]{20,}/g, 'REDACTED');
      out = out.replace(/\bhf_[A-Za-z0-9]{20,}/g, 'REDACTED');
      out = out.replace(/\bya29\.[A-Za-z0-9_-]{12,}/g, 'REDACTED');
    } catch (_) {}
    return out;
  };

  // Scan `key: value` / `key=value` / JSON-like `"key": "value"` pairs and
  // replace values for sensitive key names. Pure character scan so it works
  // on truncated JSON and plain text without breaking surrounding structure.
  const redactAssignments = (text) => {
    const chars = Array.from(String(text));
    const n = chars.length;
    const keyChar = (ch) => /[A-Za-z0-9_-]/.test(ch);
    const space = (ch) => ch === ' ' || ch === '\t' || ch === '\n' || ch === '\r';
    const headerish = /^(authorization|cookie|set-cookie|x-api-key|proxy-authorization)$/i;
    let out = '';
    let i = 0;
    while (i < n) {
      const ch = chars[i];
      const quote = ch === '"' || ch === "'" ? ch : '';
      if (!quote && (!keyChar(ch) || (i > 0 && keyChar(chars[i - 1])))) {
        out += ch;
        i += 1;
        continue;
      }
      const start = quote ? i + 1 : i;
      let j = start;
      while (j < n && keyChar(chars[j])) j += 1;
      if (j === start) {
        out += ch;
        i += 1;
        continue;
      }
      const key = chars.slice(start, j).join('');
      let k = j;
      if (quote) {
        if (chars[k] !== quote) {
          out += ch;
          i += 1;
          continue;
        }
        k += 1;
      }
      while (k < n && space(chars[k])) k += 1;
      if (chars[k] !== ':' && chars[k] !== '=') {
        out += ch;
        i += 1;
        continue;
      }
      if (!sensitiveBodyKey(key)) {
        out += ch;
        i += 1;
        continue;
      }
      k += 1;
      while (k < n && space(chars[k])) k += 1;
      const valueQuote = k < n && (chars[k] === '"' || chars[k] === "'") ? chars[k] : '';
      const vStart = valueQuote ? k + 1 : k;
      let vEnd = vStart;
      let closed = '';
      if (valueQuote) {
        let escaped = false;
        for (; vEnd < n; vEnd += 1) {
          const c = chars[vEnd];
          if (escaped) {
            escaped = false;
            continue;
          }
          if (c === '\\') {
            escaped = true;
            continue;
          }
          if (c === valueQuote) {
            closed = valueQuote;
            break;
          }
        }
      } else {
        const isHeader = headerish.test(key);
        while (vEnd < n) {
          const c = chars[vEnd];
          if (
            c === '\n' ||
            c === '\r' ||
            c === '&' ||
            c === ',' ||
            c === ';' ||
            c === '}' ||
            c === ']' ||
            c === ')' ||
            c === '>' ||
            c === '<' ||
            c === '"' ||
            c === "'"
          ) {
            break;
          }
          if (!isHeader && (c === ' ' || c === '\t')) break;
          vEnd += 1;
        }
      }
      if (vEnd === vStart) {
        out += chars.slice(i, k).join('');
        i = k;
        continue;
      }
      out += chars.slice(i, vStart).join('') + 'REDACTED';
      if (valueQuote && closed === valueQuote) {
        out += valueQuote;
        i = vEnd + 1;
      } else {
        i = vEnd;
      }
    }
    return out;
  };

  const redactJsonDeep = (value, depth, seen) => {
    try {
      if (value === null || value === undefined) return value;
      if (typeof value === 'string') return redactTokenPatterns(value);
      if (typeof value !== 'object') return value;
      if (depth > 12) return '[truncated]';
      if (seen.has(value)) return '[Circular]';
      seen.add(value);
      try {
        if (Array.isArray(value)) {
          const out = [];
          for (let i = 0; i < value.length; i += 1) {
            out.push(redactJsonDeep(value[i], depth + 1, seen));
          }
          return out;
        }
        const out = Object.create(null);
        const keys = Object.keys(value);
        for (let i = 0; i < keys.length; i += 1) {
          const key = keys[i];
          out[key] = sensitiveBodyKey(key)
            ? 'REDACTED'
            : redactJsonDeep(value[key], depth + 1, seen);
        }
        return out;
      } finally {
        seen.delete(value);
      }
    } catch (_) {
      return '[Unserializable]';
    }
  };

  const redactBodyText = (raw) => {
    let text = '';
    try {
      text = String(raw === null || raw === undefined ? '' : raw);
    } catch (_) {
      return '';
    }
    text = stripAnsiText(text);
    if (!text) return '';
    let redacted = null;
    if (/^\s*[\[{]/.test(text)) {
      try {
        const parsed = JSON.parse(text);
        redacted = stringify(redactJsonDeep(parsed, 0, new WeakSet()));
      } catch (_) {
        redacted = null;
      }
    }
    if (redacted === null) {
      redacted = redactAssignments(text);
      redacted = redactTokenPatterns(redacted);
    } else {
      redacted = redactAssignments(redacted);
      redacted = redactTokenPatterns(redacted);
    }
    return redacted;
  };

  // Bound a raw snippet before redaction (fetch already read <= 2 KiB; XHR
  // text can be large, so take a small 2x window for redaction then cut).
  const excerptBody = (text) => {
    const chars = Array.from(text);
    if (chars.length <= MAX_BODY_CHARS * 2 && utf8Length(text) <= MAX_BODY_BYTES * 2) {
      return { raw: text, truncated: false };
    }
    let out = '';
    let bytes = 0;
    const limit = Math.min(chars.length, MAX_BODY_CHARS * 2);
    for (let i = 0; i < limit; i += 1) {
      const piece = chars[i];
      const size = utf8Length(piece);
      if (bytes + size > MAX_BODY_BYTES * 2) break;
      out += piece;
      bytes += size;
    }
    return { raw: out, truncated: true };
  };

  // Escape/normalize control characters, then enforce both the 2,000-char and
  // 2-KiB caps with a visible ellipsis. `truncated` is true when anything was
  // cut (source bytes, chars or bytes).
  const makeBodySnippet = (redacted, sourceTruncated) => {
    let truncated = sourceTruncated === true;
    let clean = cleanText(redacted, MAX_BODY_CHARS * 8);
    if (clean.length >= MAX_BODY_CHARS * 8) truncated = true;
    let chars = Array.from(clean);
    if (chars.length > MAX_BODY_CHARS) {
      chars = chars.slice(0, MAX_BODY_CHARS);
      truncated = true;
    }
    if (utf8Length(chars.join('')) > MAX_BODY_BYTES) {
      let lo = 0;
      let hi = chars.length;
      while (lo < hi) {
        const mid = Math.ceil((lo + hi) / 2);
        if (utf8Length(chars.slice(0, mid).join('')) <= MAX_BODY_BYTES - 3) lo = mid;
        else hi = mid - 1;
      }
      chars = chars.slice(0, lo);
      truncated = true;
    }
    if (truncated) {
      while (chars.length >= MAX_BODY_CHARS) chars.pop();
      while (chars.length > 0 && utf8Length(chars.join('') + '…') > MAX_BODY_BYTES) chars.pop();
      chars.push('…');
    }
    return { text: chars.join(''), truncated: truncated };
  };

  const applyBodyText = (entry, text, sourceTruncated) => {
    try {
      if (!entry) return;
      const excerpt = excerptBody(String(text));
      if (!excerpt.raw) {
        if (!entry.bodySkipped) entry.bodySkipped = 'empty';
        return;
      }
      const redacted = redactBodyText(excerpt.raw);
      const snippet = makeBodySnippet(redacted, sourceTruncated === true || excerpt.truncated);
      if (!snippet.text) {
        if (!entry.bodySkipped) entry.bodySkipped = 'empty';
        return;
      }
      entry.bodySnippet = snippet.text;
      entry.bodyTruncated = snippet.truncated;
      entry.bodyBytes = Math.min(MAX_BODY_BYTES, Math.max(0, utf8Length(excerpt.raw)));
    } catch (_) {
      try {
        entry.bodySkipped = 'error';
      } catch (__) {}
    }
  };

  const skipBody = (entry, reason) => {
    try {
      if (!entry) return;
      if (BODY_SKIP_REASONS.indexOf(reason) === -1) return;
      if (!entry.bodySkipped) entry.bodySkipped = reason;
    } catch (_) {}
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

  // Read a fetch clone's stream: collect at most MAX_BODY_BYTES for the
  // snippet and measure up to SIZE_READ_CAP when Content-Length is absent.
  // The original response stream is never touched; the clone reader is
  // cancelled as soon as the bounded work is done.
  const readFetchBodyStream = (entry, reader, contentLength) => {
    let finished = false;
    let timer = null;
    let total = 0;
    const rawChunks = [];
    let rawBytes = 0;
    const clearTimer = () => {
      if (timer !== null && clearTimeoutFn) clearTimeoutFn(timer);
      timer = null;
    };
    const stopReading = () => {
      try {
        const cancelled = reader.cancel();
        if (cancelled && typeof cancelled.catch === 'function') cancelled.catch(function () {});
      } catch (_) {}
    };
    const finish = (stoppedEarly, timedOut, failed) => {
      if (finished) return;
      finished = true;
      clearTimer();
      try {
        if (contentLength === null) {
          entry.sizeBytes = Math.min(total, 1000000000);
          if (stoppedEarly || timedOut || failed) entry.sizeCapped = true;
        }
        if (timedOut && rawBytes === 0) {
          skipBody(entry, 'timeout');
          return;
        }
        if (failed && rawBytes === 0) {
          skipBody(entry, 'error');
          return;
        }
        if (rawBytes === 0) {
          skipBody(entry, 'empty');
          return;
        }
        const joined = new Uint8Array(rawBytes);
        let offset = 0;
        for (let i = 0; i < rawChunks.length; i += 1) {
          joined.set(rawChunks[i], offset);
          offset += rawChunks[i].byteLength;
        }
        let text = '';
        try {
          if (TextDecoderCtor) text = new TextDecoderCtor('utf-8').decode(joined);
        } catch (_) {
          text = '';
        }
        if (!text) {
          skipBody(entry, 'unreadable');
          return;
        }
        const sourceTruncated =
          timedOut ||
          failed ||
          total > rawBytes ||
          (contentLength !== null && contentLength > rawBytes);
        applyBodyText(entry, text, sourceTruncated);
      } catch (_) {
        skipBody(entry, 'error');
      }
    };
    if (setTimeoutFn) {
      timer = setTimeoutFn(function () {
        if (finished) return;
        stopReading();
        finish(true, true, false);
      }, BODY_READ_TIMEOUT_MS);
    }
    const pump = () => {
      if (finished) return;
      try {
        reader.read().then(
          function (chunk) {
            if (finished) return;
            if (!chunk || chunk.done) {
              finish(false, false, false);
              return;
            }
            let bytes = null;
            try {
              const value = chunk.value;
              if (value && typeof value.byteLength === 'number') {
                bytes =
                  value instanceof Uint8Array
                    ? value
                    : new Uint8Array(value.buffer, value.byteOffset || 0, value.byteLength);
              }
            } catch (_) {
              bytes = null;
            }
            if (!bytes) {
              stopReading();
              finish(true, false, false);
              return;
            }
            total += bytes.byteLength;
            if (rawBytes < MAX_BODY_BYTES) {
              const take = Math.min(MAX_BODY_BYTES - rawBytes, bytes.byteLength);
              rawChunks.push(bytes.slice(0, take));
              rawBytes += take;
            }
            if (contentLength !== null) {
              if (rawBytes >= MAX_BODY_BYTES) {
                const complete = total >= contentLength;
                stopReading();
                finish(!complete, false, false);
              } else {
                pump();
              }
              return;
            }
            if (total >= SIZE_READ_CAP) {
              stopReading();
              finish(true, false, false);
              return;
            }
            pump();
          },
          function () {
            if (finished) return;
            finish(true, false, true);
          },
        );
      } catch (_) {
        finish(true, false, true);
      }
    };
    pump();
  };

  // Fallback for clone responses without a readable stream: `clone.text()` is
  // only used when a bounded Content-Length (<= 512 KiB) is known, so the
  // clone can never buffer an unbounded body. A timer gives up waiting.
  const readFetchBodyText = (entry, clone, contentLength) => {
    let done = false;
    let timedOut = false;
    let timer = null;
    const clearTimer = () => {
      if (timer !== null && clearTimeoutFn) clearTimeoutFn(timer);
      timer = null;
    };
    if (setTimeoutFn) {
      timer = setTimeoutFn(function () {
        timedOut = true;
      }, BODY_READ_TIMEOUT_MS);
    }
    try {
      const promise = clone.text();
      if (!promise || typeof promise.then !== 'function') {
        clearTimer();
        skipBody(entry, 'unreadable');
        return;
      }
      promise.then(
        function (value) {
          if (done) return;
          done = true;
          clearTimer();
          if (timedOut) {
            skipBody(entry, 'timeout');
            return;
          }
          let text = '';
          try {
            text = String(value === null || value === undefined ? '' : value);
          } catch (_) {
            text = '';
          }
          if (!text) {
            skipBody(entry, 'empty');
            return;
          }
          applyBodyText(entry, text, contentLength > utf8Length(text));
        },
        function () {
          if (done) return;
          done = true;
          clearTimer();
          skipBody(entry, timedOut ? 'timeout' : 'error');
        },
      );
    } catch (_) {
      clearTimer();
      skipBody(entry, 'error');
    }
  };

  const captureFetchResponse = (entry, response) => {
    try {
      if (!entry || !response) return;
      const headers = response.headers;
      const getHeader = (name) => {
        try {
          return headers && typeof headers.get === 'function' ? headers.get(name) : null;
        } catch (_) {
          return null;
        }
      };
      const contentType = normalizeContentType(getHeader('content-type'));
      if (contentType) entry.contentType = contentType;
      let contentLength = null;
      const lengthRaw = getHeader('content-length');
      if (lengthRaw !== null && lengthRaw !== undefined && lengthRaw !== '') {
        const length = Number(lengthRaw);
        if (isFinite(length) && length >= 0) {
          contentLength = Math.floor(Math.min(length, 1000000000));
        }
      }
      if (contentLength !== null) entry.sizeBytes = contentLength;
      let status = 0;
      try {
        status = Number(response.status) || 0;
      } catch (_) {}
      if (status === 204 || status === 304 || entry.method === 'HEAD') {
        skipBody(entry, 'empty');
        return;
      }
      if (!isTextLikeContentType(contentType)) {
        skipBody(entry, /event-stream/i.test(contentType) ? 'streaming' : 'not-text');
        return;
      }
      if (contentLength !== null && contentLength > MAX_BODY_SOURCE_BYTES) {
        skipBody(entry, 'too-large');
        return;
      }
      if (contentLength === 0) {
        skipBody(entry, 'empty');
        return;
      }
      let clone = null;
      try {
        if (typeof response.clone === 'function') clone = response.clone();
      } catch (_) {
        clone = null;
      }
      if (!clone) {
        skipBody(entry, 'unreadable');
        return;
      }
      let reader = null;
      try {
        if (clone.body && typeof clone.body.getReader === 'function') {
          reader = clone.body.getReader();
        }
      } catch (_) {
        reader = null;
      }
      if (reader) {
        readFetchBodyStream(entry, reader, contentLength);
        return;
      }
      if (contentLength === null || contentLength > MAX_BODY_SOURCE_BYTES || typeof clone.text !== 'function') {
        skipBody(entry, 'unreadable');
        return;
      }
      readFetchBodyText(entry, clone, contentLength);
    } catch (_) {
      skipBody(entry, 'error');
    }
  };

  // XHR bodies are only read in `loadend`, after the page's own handlers have
  // observed the response (listeners here never stop propagation or alter
  // responseText/response). Only text/JSON response types with a text-like
  // Content-Type are captured; binary/streaming/oversized bodies are skipped.
  const captureXhrBody = (entry, xhr, status) => {
    try {
      if (!entry || !xhr || status <= 0) return;
      const getHeader = (name) => {
        try {
          return typeof xhr.getResponseHeader === 'function'
            ? xhr.getResponseHeader(name)
            : null;
        } catch (_) {
          return null;
        }
      };
      const contentType = normalizeContentType(getHeader('content-type'));
      if (contentType) entry.contentType = contentType;
      let contentLength = null;
      const lengthRaw = getHeader('content-length');
      if (lengthRaw !== null && lengthRaw !== undefined && lengthRaw !== '') {
        const length = Number(lengthRaw);
        if (isFinite(length) && length >= 0) {
          contentLength = Math.floor(Math.min(length, 1000000000));
        }
      }
      if (!isTextLikeContentType(contentType)) {
        skipBody(entry, /event-stream/i.test(contentType) ? 'streaming' : 'not-text');
        return;
      }
      if (contentLength !== null && contentLength > MAX_BODY_SOURCE_BYTES) {
        skipBody(entry, 'too-large');
        return;
      }
      if (contentLength === 0) {
        skipBody(entry, 'empty');
        return;
      }
      if (contentLength === null && entry.sizeBytes > MAX_BODY_SOURCE_BYTES) {
        skipBody(entry, 'too-large');
        return;
      }
      let responseType = '';
      try {
        responseType = String(xhr.responseType || '');
      } catch (_) {
        responseType = '';
      }
      let text = null;
      if (responseType === '' || responseType === 'text') {
        try {
          if (typeof xhr.responseText === 'string') text = xhr.responseText;
        } catch (_) {
          text = null;
        }
      } else if (responseType === 'json') {
        try {
          const value = xhr.response;
          if (typeof value === 'string') text = value;
          else if (value !== null && value !== undefined) text = stringify(value);
        } catch (_) {
          text = null;
        }
      } else {
        skipBody(entry, 'unreadable');
        return;
      }
      if (text === null) {
        skipBody(entry, 'unreadable');
        return;
      }
      if (!text) {
        skipBody(entry, 'empty');
        return;
      }
      applyBodyText(entry, text, false);
    } catch (_) {
      skipBody(entry, 'error');
    }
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
                captureFetchResponse(entry, response);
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
            // T88: response body snippet (text-like responses only), read after
            // the page's own handlers saw the completed XHR.
            captureXhrBody(entry, xhr, status);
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

  // -- WebSocket capture (T94) ----------------------------------------------
  //
  // One network entry per connection (same 250-entry ring, updated in place
  // for every open/message/close/error transition so a long-lived socket never
  // evicts other entries). Only metadata is captured: state, negotiated
  // protocol, message counts, UTF-8/binary payload byte sizes and close
  // code/reason. Payload contents are never stored, inspected or copied.
  //
  // `window.WebSocket` is replaced by a thin subclass so the native
  // constructor/methods stay in charge: `send`/`close` call `super` with the
  // original arguments and return/throw exactly what the native method does.
  // Static constants are inherited (and copied defensively); instance handler
  // properties, `addEventListener`/`removeEventListener`, `instanceof`,
  // binaryType/readyState/url/protocol/extensions/bufferedAmount are all the
  // native ones. Our open/message/close/error listeners are added in the
  // constructor (before any user listener) and never call preventDefault,
  // stopPropagation or mutate the event.

  const wsClamp = (value, max) => {
    try {
      if (typeof value !== 'number' || !isFinite(value) || value < 0) return 0;
      return Math.min(max, Math.floor(value));
    } catch (_) {
      return 0;
    }
  };

  const wsPending = (entry) => {
    try {
      return entry.ws.state === 'connecting' || entry.ws.state === 'closing';
    } catch (_) {
      return false;
    }
  };

  // `ok` keeps the T76 meaning "useful success": a WS entry is ok once its
  // handshake opened (101) and it did not end in an error/abnormal close.
  const wsOk = (entry) => {
    try {
      return (
        entry.status === 101 && (entry.ws.state === 'open' || entry.ws.state === 'closed')
      );
    } catch (_) {
      return false;
    }
  };

  const wsSync = (entry) => {
    try {
      entry.pending = wsPending(entry);
      entry.ok = wsOk(entry);
      if (
        entry.ws.state === 'connecting' ||
        entry.ws.state === 'open' ||
        entry.ws.state === 'closing'
      ) {
        entry.durationMs = Math.max(0, Math.min(86400000, now() - entry.startedAt));
      }
    } catch (_) {}
  };

  const wsProtocolLabel = (value) => {
    let text = '';
    try {
      text = String(value === null || value === undefined ? '' : value).trim();
    } catch (_) {
      return '';
    }
    text = text.replace(/[^A-Za-z0-9._\-/+]/g, '').slice(0, MAX_WS_PROTOCOL);
    return text;
  };

  const wsReasonLabel = (value) => {
    let text = '';
    try {
      text = cleanText(value, MAX_WS_REASON);
    } catch (_) {
      return '';
    }
    return text.replace(/[\n\t]/g, ' ');
  };

  // Byte length of a sent/received payload without retaining its content.
  // text -> UTF-8 bytes; Blob -> .size; ArrayBuffer/ArrayBufferView ->
  // .byteLength; anything else -> 0 (unknown size, never guessed).
  const wsPayloadBytes = (data) => {
    try {
      if (typeof data === 'string') return Math.min(MAX_WS_BYTES, utf8Length(data));
      if (BlobCtor && data instanceof BlobCtor) return wsClamp(data.size, MAX_WS_BYTES);
      if (data && typeof data.byteLength === 'number') {
        return wsClamp(data.byteLength, MAX_WS_BYTES);
      }
      if (data && typeof data.size === 'number') return wsClamp(data.size, MAX_WS_BYTES);
    } catch (_) {}
    return 0;
  };

  const wsCloseCode = (value) => {
    try {
      if (typeof value !== 'number' || !isFinite(value) || value <= 0) return 0;
      return Math.max(0, Math.min(4999, Math.floor(value)));
    } catch (_) {
      return 0;
    }
  };

  const newWsMeta = () => ({
    state: 'connecting',
    protocol: '',
    sentMessages: 0,
    receivedMessages: 0,
    sentBytes: 0,
    receivedBytes: 0,
    closeCode: 0,
    closeReason: '',
    error: '',
  });

  const newWebSocketEntry = (rawUrl) => {
    const entry = startNetwork('websocket', 'WS', rawUrl);
    entry.pending = true;
    entry.ok = false;
    entry.ws = newWsMeta();
    return entry;
  };

  // A constructor that throws still records one failed attempt with the
  // sanitized URL it was given (no URL at all -> nothing useful to record).
  const recordFailedWebSocket = (rawUrl) => {
    try {
      if (!sanitizeUrl(rawUrl)) return;
      const entry = newWebSocketEntry(rawUrl);
      entry.pending = false;
      entry.ok = false;
      entry.status = 0;
      entry.ws.state = 'failed';
      entry.ws.error = WS_ERR_FAILED;
      entry.error = WS_ERR_FAILED;
      wsSync(entry);
    } catch (_) {}
  };

  // Observe one live socket. Listeners are attached in the constructor, before
  // page code can add its own; they only count and never alter the event.
  const observeWebSocket = (socket, rawUrl, meta) => {
    const entry = newWebSocketEntry('');
    try {
      // Prefer the normalized absolute URL the native socket exposes.
      let absolute = '';
      try {
        if (typeof socket.url === 'string' && socket.url) absolute = socket.url;
      } catch (_) {}
      entry.url = sanitizeUrl(absolute || rawUrl);
      if (meta) meta.set(socket, entry);
      socket.addEventListener('open', function () {
        try {
          const ws = entry.ws;
          ws.state = 'open';
          try {
            ws.protocol = wsProtocolLabel(socket.protocol);
          } catch (_) {}
          entry.status = 101;
          wsSync(entry);
        } catch (_) {}
      });
      socket.addEventListener('message', function (event) {
        try {
          const ws = entry.ws;
          let data;
          try {
            data = event ? event.data : undefined;
          } catch (_) {
            data = undefined;
          }
          ws.receivedMessages = Math.min(MAX_WS_MESSAGES, ws.receivedMessages + 1);
          ws.receivedBytes = Math.min(MAX_WS_BYTES, ws.receivedBytes + wsPayloadBytes(data));
          if (ws.state === 'connecting') {
            ws.state = 'open';
            entry.status = 101;
          }
          if (!ws.protocol) {
            try {
              ws.protocol = wsProtocolLabel(socket.protocol);
            } catch (_) {}
          }
          wsSync(entry);
        } catch (_) {}
      });
      socket.addEventListener('error', function () {
        try {
          const ws = entry.ws;
          if (ws.state !== 'closed' && ws.state !== 'failed') {
            ws.state = 'error';
            if (!ws.error) ws.error = WS_ERR_GENERIC;
            entry.error = ws.error;
          }
          wsSync(entry);
        } catch (_) {}
      });
      socket.addEventListener('close', function (event) {
        try {
          const ws = entry.ws;
          let code = 0;
          let reason = '';
          let wasClean = false;
          try {
            code = wsCloseCode(event ? event.code : 0);
            reason = wsReasonLabel(event ? event.reason : '');
            wasClean = !!(event && event.wasClean === true);
          } catch (_) {}
          ws.closeCode = code;
          ws.closeReason = reason;
          if (!ws.protocol) {
            try {
              ws.protocol = wsProtocolLabel(socket.protocol);
            } catch (_) {}
          }
          if (!wasClean) {
            ws.state = 'error';
            if (!ws.error) ws.error = WS_ERR_ABNORMAL;
            entry.error = ws.error;
          } else if (ws.state !== 'error') {
            ws.state = 'closed';
          }
          if (ws.state === 'error' && !entry.error && ws.error) entry.error = ws.error;
          entry.pending = false;
          entry.durationMs = Math.max(0, Math.min(86400000, now() - entry.startedAt));
          entry.ok = wsOk(entry);
        } catch (_) {}
      });
    } catch (_) {}
    return entry;
  };

  const wsArgsUrl = (args) => {
    try {
      const first = args && args.length > 0 ? args[0] : '';
      if (typeof first === 'string') return first;
      if (first && typeof first === 'object') {
        if (typeof first.href === 'string') return first.href;
        if (typeof first.url === 'string') return first.url;
      }
      return String(first === null || first === undefined ? '' : first);
    } catch (_) {
      return '';
    }
  };

  try {
    const NativeWebSocket = window.WebSocket;
    if (typeof NativeWebSocket === 'function' && NativeWebSocket.prototype) {
      const wsMeta = new WeakMap();
      class TracedWebSocket extends NativeWebSocket {
        constructor(...args) {
          let socket;
          try {
            socket = super(...args);
          } catch (error) {
            try {
              recordFailedWebSocket(wsArgsUrl(args));
            } catch (_) {}
            throw error;
          }
          try {
            observeWebSocket(socket, wsArgsUrl(args), wsMeta);
          } catch (_) {}
        }

        send(...args) {
          const result = super.send(...args);
          try {
            const entry = wsMeta.get(this);
            if (entry && entry.ws) {
              const data = args.length > 0 ? args[0] : undefined;
              entry.ws.sentMessages = Math.min(
                MAX_WS_MESSAGES,
                entry.ws.sentMessages + 1,
              );
              entry.ws.sentBytes = Math.min(
                MAX_WS_BYTES,
                entry.ws.sentBytes + wsPayloadBytes(data),
              );
              wsSync(entry);
            }
          } catch (_) {}
          return result;
        }

        close(...args) {
          const result = super.close(...args);
          try {
            const entry = wsMeta.get(this);
            if (entry && entry.ws) {
              const ws = entry.ws;
              if (ws.state === 'open' || ws.state === 'connecting') {
                ws.state = 'closing';
              }
              if (!ws.protocol) {
                try {
                  ws.protocol = wsProtocolLabel(this.protocol);
                } catch (_) {}
              }
              wsSync(entry);
            }
          } catch (_) {}
          return result;
        }
      }
      // Static constants are inherited through `extends`; copy defensively in
      // case a runtime does not chain them. `instanceof` works both ways
      // (`ws instanceof WebSocket` and `ws instanceof NativeWebSocket`).
      const wsConstants = ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED'];
      for (let i = 0; i < wsConstants.length; i += 1) {
        const key = wsConstants[i];
        try {
          if (typeof TracedWebSocket[key] !== 'number') {
            Object.defineProperty(TracedWebSocket, key, {
              value: NativeWebSocket[key],
              enumerable: true,
              configurable: true,
            });
          }
        } catch (_) {}
      }
      try {
        if (TracedWebSocket.name !== 'WebSocket') {
          Object.defineProperty(TracedWebSocket, 'name', {
            value: 'WebSocket',
            configurable: true,
          });
        }
      } catch (_) {}
      window.WebSocket = TracedWebSocket;
    }
  } catch (_) {}

  // -- read / clear API -----------------------------------------------------

  // Shape one network entry for `read()` output. Body fields (snippet,
  // truncation flag, raw byte count, content type, skip reason) are included
  // ONLY when the caller opted in with `includeBodies: true`, so the default
  // T76 payload stays byte-for-byte free of body data.
  const publicNetworkEntry = (entry, includeBodies, maxBodyChars) => {
    const out = {
      id: entry.id,
      seq: entry.seq,
      kind: entry.kind,
      method: entry.method,
      url: entry.url,
      status: entry.status,
      ok: entry.ok,
      durationMs: entry.durationMs,
      sizeBytes: entry.sizeBytes,
      startedAt: entry.startedAt,
      pending: entry.pending,
    };
    if (entry.error) out.error = entry.error;
    if (entry.resourceType) out.resourceType = entry.resourceType;
    if (entry.sizeCapped) out.sizeCapped = true;
    // T94: WebSocket metadata only — counts/bytes/state/close info. Message
    // payloads are never part of an entry, so includeBodies cannot expose them.
    if (entry.kind === 'websocket' && entry.ws) {
      out.pending = wsPending(entry);
      out.ok = wsOk(entry);
      if (
        entry.ws.state === 'connecting' ||
        entry.ws.state === 'open' ||
        entry.ws.state === 'closing'
      ) {
        out.durationMs = Math.max(0, Math.min(86400000, now() - entry.startedAt));
      }
      out.ws = {
        state: entry.ws.state,
        protocol: entry.ws.protocol || '',
        sentMessages: wsClamp(entry.ws.sentMessages, MAX_WS_MESSAGES),
        receivedMessages: wsClamp(entry.ws.receivedMessages, MAX_WS_MESSAGES),
        sentBytes: wsClamp(entry.ws.sentBytes, MAX_WS_BYTES),
        receivedBytes: wsClamp(entry.ws.receivedBytes, MAX_WS_BYTES),
        closeCode: wsCloseCode(entry.ws.closeCode),
        closeReason: wsReasonLabel(entry.ws.closeReason),
      };
      if (entry.ws.error) out.ws.error = entry.ws.error;
    }
    if (includeBodies) {
      if (entry.contentType) out.contentType = entry.contentType;
      if (entry.bodySkipped) out.bodySkipped = entry.bodySkipped;
      if (typeof entry.bodySnippet === 'string') {
        let snippet = entry.bodySnippet;
        let truncated = entry.bodyTruncated === true;
        if (snippet.length > maxBodyChars) {
          snippet = snippet.slice(0, Math.max(0, maxBodyChars - 1)) + '…';
          truncated = true;
        }
        out.bodySnippet = snippet;
        out.bodyTruncated = truncated;
        out.bodyBytes = Math.max(
          0,
          Math.min(MAX_BODY_BYTES, Math.floor(Number(entry.bodyBytes) || 0)),
        );
      }
    }
    return out;
  };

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
    let includeBodies = false;
    let maxBodyChars = MAX_BODY_CHARS;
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
      includeBodies = opts.includeBodies === true;
      try {
        if (typeof opts.maxBodyChars === 'number' && isFinite(opts.maxBodyChars)) {
          maxBodyChars = Math.max(1, Math.min(MAX_BODY_CHARS, Math.floor(opts.maxBodyChars)));
        }
      } catch (_) {}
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
    if (kind === 'network') {
      result.entries = selected.slice(start).map(function (entry) {
        return publicNetworkEntry(entry, includeBodies, maxBodyChars);
      });
    } else {
      result.entries = selected.slice(start);
    }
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
