/** Presentation only. Keep values as text, never evaluate YAML, resolve
 * aliases or feed a header (including a malformed one) to Markdown. */
export interface MarkdownProperty {
  key: string;
  value: string;
  nested?: boolean;
}

interface MarkdownDocument {
  body: string;
  properties?: MarkdownProperty[];
  literal?: string;
}

const MAX_HEADER = 64 * 1024;
const MAX_LINES = 2048;
const MAX_PROPERTIES = 256;
const COMMENT = /(?:^|\s)#/;

function property(head: string, continuation: string[]): MarkdownProperty | null {
  const colon = head.indexOf(':');
  if (colon < 1 || (colon + 1 < head.length && !/[ \t]/.test(head[colon + 1]))) return null;
  const key = head.slice(0, colon);
  const value = head.slice(colon + 1).trim();
  while (continuation.length && !continuation.at(-1)?.trim()) continuation.pop();
  if (value.startsWith('"') || value.startsWith("'")) {
    const inner = value.slice(1, -1);
    // Never guess the meaning of escapes or continue an unterminated quote.
    if (continuation.length || value.length < 2 || !value.endsWith(value[0]) ||
        (value.startsWith('"') ? /["\\]/.test(inner) : inner.includes("'"))) return null;
    return { key, value: inner };
  }
  if (COMMENT.test(value)) return null;
  if (!continuation.length) return { key, value };

  const indent = continuation.reduce((width, line) =>
    line.trim() ? Math.min(width, line.length - line.trimStart().length) : width, Infinity);
  const lines = continuation.map(line => line.slice(indent));
  if (!value) return { key, value: lines.join('\n'), nested: true };
  if (/^\|[+-]?\d?$/.test(value)) return { key, value: lines.join('\n') };
  const fold = /^>[+-]?\d?$/.test(value);
  if (!fold && lines.some(line => COMMENT.test(line))) return null;
  return { key, value: [fold ? '' : value, ...lines.map(line => line.trim())].filter(Boolean).join(' ') };
}

function readProperties(header: string): MarkdownProperty[] | undefined {
  if (header.length > MAX_HEADER) return;
  const source = header.split('\n', MAX_LINES + 1);
  if (source.length > MAX_LINES) return;
  const lines = source.filter(line => !line.startsWith('#'));
  const entries: MarkdownProperty[] = [];
  let first = -1;
  for (let at = 0; at <= lines.length; at++) {
    if (at < lines.length && (!lines[at] || /^(?:\s|-(?:\s|$))/.test(lines[at]))) {
      if (first < 0 && lines[at].trim()) return;
      continue;
    }
    if (first >= 0) {
      if (entries.length === MAX_PROPERTIES) return;
      const entry = property(lines[first], lines.slice(first + 1, at));
      if (!entry) return;
      entries.push(entry);
    }
    first = at;
  }
  return entries.length ? entries : undefined;
}

/** Recognize only a leading, column-zero pair of YAML delimiters. The
 * unmodified body keeps its original line endings and heading anchors.
 * Large or ambiguous metadata stays in one literal block in Preview. */
export function splitMarkdownFrontmatter(text: string, truncated = false): MarkdownDocument {
  const opening = /^\uFEFF?---[ \t]*\r?\n/.exec(text);
  if (!opening) return { body: text };
  const start = opening[0].length;
  const fence = /\r?\n---[ \t]*(?:\r?\n|$)/g;
  fence.lastIndex = start - 1; // Allow an empty header.
  const closing = fence.exec(text);
  if (!closing) {
    // A partial read can stop inside the metadata. Keep that prefix inert.
    return truncated ? { body: '', literal: text } : { body: text };
  }
  const body = text.slice(fence.lastIndex);
  const header = text.slice(start, closing.index).replace(/\r\n?/g, '\n');
  if (!header.trim()) return { body };
  const properties = readProperties(header);
  return properties ? { body, properties } : { body, literal: header };
}
