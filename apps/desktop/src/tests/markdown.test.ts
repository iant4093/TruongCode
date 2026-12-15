// @vitest-environment jsdom
import { beforeAll, describe, expect, it } from 'vitest';
import { ensureHighlighter, highlightCode, isHighlighterReady, normalizeLanguage } from '../lib/highlight';
import {
  escapeHtml,
  renderCodeBlock,
  renderMarkdown,
  sanitizeHtml,
} from '../lib/markdown';

describe('escapeHtml / sanitizeHtml', () => {
  it('escapes the five HTML-significant characters', () => {
    expect(escapeHtml(`<a href="x" title='y'>&`)).toBe(
      '&lt;a href=&quot;x&quot; title=&#39;y&#39;&gt;&amp;',
    );
  });

  it('strips scripts, event handlers, style tags and javascript: URLs', () => {
    const dirty =
      '<img src="x" onerror="alert(1)"><script>alert(2)</script>' +
      '<a href="javascript:alert(3)" onclick="alert(4)">click</a>' +
      '<style>body{display:none}</style><iframe src="https://evil.test"></iframe>' +
      '<b>bold-ish</b>';
    const clean = sanitizeHtml(dirty);
    expect(clean).not.toMatch(/onerror|onclick|javascript:|<script|<style|<iframe/i);
    expect(clean).toContain('click');
    expect(clean).toContain('bold-ish');
  });

  it('hardens external links with target and rel and keeps safe attributes', () => {
    const clean = sanitizeHtml('<a href="https://example.com/docs" title="Docs">docs</a>');
    expect(clean).toContain('href="https://example.com/docs"');
    expect(clean).toContain('target="_blank"');
    expect(clean).toContain('rel="noopener noreferrer nofollow"');
    expect(clean).toContain('title="Docs"');
  });

  it('never passes through HTML when given an empty string', () => {
    expect(sanitizeHtml('')).toBe('');
  });
});

describe('renderMarkdown', () => {
  it('renders GFM headings, lists, blockquotes, links, tables and inline code', () => {
    const html = renderMarkdown(
      [
        '# Heading',
        '',
        'Some **bold** and *italic* and `inline` and [docs](https://example.com "Docs").',
        '',
        '> quoted line',
        '',
        '- one',
        '- two',
        '',
        '| col | value |',
        '| --- | --- |',
        '| a | 1 |',
        '',
      ].join('\n'),
    );
    expect(html).toContain('<h1>Heading</h1>');
    expect(html).toContain('<strong>bold</strong>');
    expect(html).toContain('<em>italic</em>');
    expect(html).toContain('<code>inline</code>');
    expect(html).toContain('href="https://example.com"');
    expect(html).toContain('title="Docs"');
    expect(html).toContain('>docs</a>');
    expect(html).toContain('<blockquote>');
    expect(html).toContain('<li>one</li>');
    expect(html).toContain('<table>');
    expect(html).toContain('<th>col</th>');
    expect(html).toContain('<td>a</td>');
  });

  it('escapes raw HTML in the Markdown source instead of trusting it', () => {
    const html = renderMarkdown(
      'Hello <script>alert(1)</script> and <img src=x onerror=alert(2)> <b>raw</b>',
    );
    expect(html).not.toContain('<script');
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<b>');
    expect(html).toContain('&lt;script&gt;alert(1)&lt;/script&gt;');
    expect(html).toContain('&lt;img src=x onerror=alert(2)&gt;');
  });

  it('strips unsafe link and image URLs while keeping safe links', () => {
    const html = renderMarkdown(
      '[bad](javascript:alert(1)) [data](data:text/html;base64,PHNjcmlwdD4=) [safe](https://example.com) ![pic](javascript:alert(2))',
    );
    expect(html).not.toContain('javascript:');
    expect(html).not.toContain('data:text/html');
    expect(html).toContain('<a href="https://example.com"');
    expect(html).toContain('target="_blank"');
    expect(html).toContain('bad');
  });

  it('renders a fenced code block as a plain escaped shell before Shiki is ready', () => {
    const html = renderMarkdown('```ts\nconst x = "<script>";\n```');
    expect(html).toContain('class="md-code"');
    expect(html).toContain('data-lang="ts"');
    expect(html).toContain('class="md-code-lang">TS<');
    expect(html).toContain('class="md-code-copy"');
    expect(html).toContain('data-code-copy="true"');
    expect(html).toContain('aria-label="Copy ts code"');
    expect(html).toContain('class="md-code-plain"');
    expect(html).toContain('const x = "&lt;script&gt;";');
    expect(html).not.toContain('<script>');
  });

  it('renders an unclosed fence during streaming as a code block without throwing', () => {
    const html = renderMarkdown('Working on it:\n\n```rust\nfn main() {');
    expect(html).toContain('<p>Working on it:</p>');
    expect(html).toContain('data-lang="rust"');
    expect(html).toContain('fn main() {');
  });

  it('uses the highlight callback and sanitizes its output', () => {
    const highlighter = (code: string, lang: string) =>
      `<pre class="shiki houston" style="background-color:#17191e"><code><span style="color:#FFB066">${escapeHtml(lang)}</span>${escapeHtml(code)}</code></pre>`;
    const html = renderMarkdown('```ts\nconst x = 1;\n```', { highlight: highlighter });
    expect(html).toContain('md-code-shiki');
    expect(html).toContain('class="shiki houston"');
    expect(html).toContain('style="color:#FFB066"');
    expect(html).toContain('const x = 1;');

    const hostile = () =>
      '<pre onclick="alert(1)"><script>alert(2)</script><span style="color:#FFB066">ok</span></pre>';
    const cleaned = renderMarkdown('```ts\nx\n```', { highlight: hostile });
    expect(cleaned).not.toContain('onclick');
    expect(cleaned).not.toContain('<script');
    expect(cleaned).toContain('ok');
  });

  it('falls back to plain escaped text when the highlight callback throws or returns null', () => {
    const throwing = () => {
      throw new Error('highlighter exploded');
    };
    const html = renderMarkdown('```unknownlang\nfoo <bar>\n```', { highlight: throwing });
    expect(html).toContain('class="md-code-plain"');
    expect(html).toContain('foo &lt;bar&gt;');

    const plain = renderMarkdown('```\njust text\n```');
    expect(plain).toContain('class="md-code-lang">TEXT<');
    expect(plain).toContain('just text');
  });

  it('handles empty and malformed input gracefully', () => {
    expect(renderMarkdown('')).toBe('');
    expect(() => renderMarkdown('```')).not.toThrow();
    expect(renderMarkdown('plain text').trim()).toBe('<p>plain text</p>');
  });
});

describe('renderCodeBlock', () => {
  it('escapes language labels and code in the plain fallback', () => {
    const html = renderCodeBlock('<b>code</b>', '"><img src=x onerror=alert(1)>');
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<b>code');
    expect(html).toContain('&lt;b&gt;code&lt;/b&gt;');
  });

  it('normalizes language info strings like the TUI fence parser', () => {
    expect(normalizeLanguage('ts')).toBe('ts');
    expect(normalizeLanguage('{.ts} title="x"')).toBe('ts');
    expect(normalizeLanguage('  TypeScript  ')).toBe('typescript');
    expect(normalizeLanguage('')).toBe('');
    expect(normalizeLanguage(null)).toBe('');
    expect(normalizeLanguage('c++')).toBe('c++');
  });
});

describe('Shiki lazy highlighter', () => {
  beforeAll(async () => {
    const ready = await ensureHighlighter();
    expect(ready).toBe(true);
  }, 30_000);

  it('becomes ready and highlights a bundled language with the houston theme', () => {
    expect(isHighlighterReady()).toBe(true);
    const html = renderMarkdown('```ts\nconst x: number = 42;\n```', { highlight: highlightCode });
    expect(html).toContain('md-code-shiki');
    expect(html).toContain('class="shiki houston"');
    expect(html).toContain('style="color:');
    expect(html).toContain('const');
    // Shiki's inline `background-color` is overridden by the Copper Tide code
    // surface rule in `app.css` (`!important`), keeping the panel ink-blue.
    expect(html).toContain('background-color:#17191e');
  }, 30_000);

  it('supports aliases and returns null for unbundled or plain languages', () => {
    expect(highlightCode('let x = 1;', 'ts')).toContain('class="shiki houston"');
    expect(highlightCode('echo hi', 'sh')).toContain('class="shiki houston"');
    expect(highlightCode('plain', 'text')).toBeNull();
    expect(highlightCode('plain', '')).toBeNull();
    expect(highlightCode('x = 1', 'cobol')).toBeNull();
  });

  it('handles multiple code blocks and language switching inside one message', () => {
    const html = renderMarkdown(
      ['```rust', 'fn main() {}', '```', '', 'then', '', '```json', '{"a": 1}', '```'].join('\n'),
      { highlight: highlightCode },
    );
    expect(html.match(/md-code-shiki/g)).toHaveLength(2);
    expect(html).toContain('data-lang="rust"');
    expect(html).toContain('data-lang="json"');
  });

  it('streams markdown with an unclosed fence while Shiki is ready', () => {
    const html = renderMarkdown('```ts\nconst x = 1', { highlight: highlightCode });
    expect(html).toContain('md-code');
    expect(html).toContain('const');
  });
});
