// @vitest-environment jsdom
import { beforeAll, describe, expect, it } from 'vitest';
import { ensureHighlighter, highlightCode, isHighlighterReady, normalizeLanguage } from '../lib/highlight';
import { MAX_SESSION_MENTIONS_PER_TEXT } from '../lib/sessionMentions';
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

  it('renders GFM task lists as disabled checkboxes and keeps raw inputs escaped', () => {
    const html = renderMarkdown('- [x] done\n- [ ] todo\n');
    expect((html.match(/<input/g) ?? []).length).toBe(2);
    expect(html).toMatch(/<input[^>]*checked[^>]*>/);
    expect(html).toMatch(/<input[^>]*type="checkbox"[^>]*>/);
    expect((html.match(/disabled/g) ?? []).length).toBeGreaterThanOrEqual(2);
    expect(html).toContain('done');
    expect(html).toContain('todo');
    // Raw HTML in Markdown stays escaped: an authored <input> is text, not a control.
    const raw = renderMarkdown('<input type="text" value="x">');
    expect(raw).not.toContain('<input');
    expect(raw).toContain('&lt;input');
    // GFM tables/charts still work alongside the task-list allowlist.
    expect(renderMarkdown('| a |\n| - |\n| 1 |')).toContain('<table>');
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

describe('session mention links (T44)', () => {
  const A = '550e8400-e29b-41d4-a716-446655440000';
  const B = '6ba7b810-9dad-11d1-80b4-00c04fd430c8';

  function mentionOptions(labels: Record<string, string> = {}) {
    const labelOf = (id: string) => labels[id] ?? `Session ${id.slice(0, 8)}`;
    return {
      sessionMention: {
        label: labelOf,
        title: (id: string) => `Open session: ${labelOf(id)}`,
      },
    };
  }

  function buttonCount(html: string): number {
    return (html.match(/data-session-id=/g) ?? []).length;
  }

  it('recognizes verified sibling IDs and complete single-token spans only when explicitly enabled', () => {
    const tokens: [string, string, number | undefined][] = [];
    const sessionMention = {
      ...mentionOptions({ [A]: '<i>Review</i>' }).sessionMention,
      sibling: (id: string) => id === A ? 321 : undefined,
      rendered: (id: string, raw: string, created?: number) => { tokens.push([id, raw, created]); },
    };
    const code = '\x60' + A.toUpperCase() + '\x60';
    const typed = '\x60\x60 @session:' + A + ' \x60\x60';
    const text = 'See (' + A + '), **' + A + '** and ' + code + ' or ' + typed + '.\n\n' +
      '- ' + A + '\n- ' + B + ' and \x60@session:' + B + '\x60\n\nExplicit @session:' + B;
    const html = renderMarkdown(text, { sessionMention });
    expect(tokens).toEqual([
      [A, A, 321], [A, A, 321], [A, code, 321], [A, typed, 321], [A, A, 321], [B, '@session:' + B, undefined],
    ]);
    expect(buttonCount(html)).toBe(6);
    expect(html).toContain('&lt;i&gt;Review&lt;/i&gt;');
    expect(html).toContain('<code>@session:' + B + '</code>');
    expect(html).toContain('data-session-raw="' + typed + '"');
    expect(buttonCount(renderMarkdown(text, mentionOptions()))).toBe(1);
    expect(buttonCount(renderMarkdown(text, { previewLinks: true, sessionMention }))).toBe(1);
  });

  it('keeps paths, commands, URLs, links, escapes, blocks and malformed sibling references literal', () => {
    const lookedUp: string[] = [];
    const sessionMention = { ...mentionOptions().sessionMention, sibling: (id: string) => { lookedUp.push(id); return 321; } };
    for (const value of [
      A + '/foo', './' + A, A + '.tsx', A + ':40', A + '?x', A + '@site.local', 'x-' + A, 'dir\\' + A,
      'https://example.test/' + A, '[' + A + '](file.ts)', '![icon ' + A + '](pic.png)',
      '[\x60' + A + '\x60](url)', '[**' + A + '**](foo)', '[' + A + '][name]\n\n[name]: file',
      '\x60echo ' + A + '\x60', '\x60' + A + ' ' + A + '\x60', '\x60' + A + '\n\x60',
      '/path/\x60' + A + '\x60', '\x60' + A + '\x60.txt', 'file://' + A, A + '\\test',
      '    ' + A + '\n', '\x60\x60\x60\n' + A + '\n\x60\x60\x60', '~~~\n' + A + '\n~~~',
      '<span> ' + A + ' </span>', 'test' + A, A + '_suffix', '汉' + A, A + '文', '\\' + A,
    ]) expect(buttonCount(renderMarkdown(value, { sessionMention })), value).toBe(0);
    expect(lookedUp).toEqual([]);
  });

  it('bounds verified references across long paragraphs without discarding any later source', () => {
    let lookups = 0;
    const sessionMention = { ...mentionOptions().sessionMention, sibling: () => ++lookups };
    const text = (A + ' ').repeat(2_000) + '\n\n' + B + ' tail';
    const html = renderMarkdown(text, { sessionMention });
    expect(buttonCount(html)).toBe(MAX_SESSION_MENTIONS_PER_TEXT);
    expect(lookups).toBe(MAX_SESSION_MENTIONS_PER_TEXT);
    expect(html).toContain(A + ' ' + A);
    expect(html).toContain(B + ' tail');
  });

  it('renders @session tokens as clickable chips carrying the id, raw token and escaped label', () => {
    const html = renderMarkdown(`See @session:${A}, then @session:${B}.`, {
      ...mentionOptions({ [A]: 'Fix login' }),
    });
    expect(buttonCount(html)).toBe(2);
    expect(html).toContain('class="session-link md-session-link"');
    expect(html).toContain('type="button"');
    expect(html).toContain(`data-session-id="${A}"`);
    expect(html).toContain(`data-session-raw="@session:${A}"`);
    expect(html).toContain('title="Open session: Fix login"');
    expect(html).toContain('aria-label="Open session: Fix login"');
    expect(html).toContain('<span class="session-link-label">Fix login</span>');
    expect(html).toContain(`data-session-id="${B}"`);
    // Unknown title → short-id fallback label.
    expect(html).toContain('<span class="session-link-label">Session 6ba7b810</span>');
    // Surrounding punctuation stays outside the chip as plain text.
    expect(html).toContain('See <button');
    expect(html).toContain('</button>, then');
    expect(html).toContain('</button>.');
  });

  it('reports only real, ordered chip tokens for context actions and preserves original spelling', () => {
    const a = '@session:' + A.toUpperCase();
    const b = '@session:' + B;
    const tokens: string[][] = [];
    const html = renderMarkdown([a, '\x60' + b + '\x60', '[' + b + '](file.ts)', '**' + b + '**',
      '\x60\x60\x60\n' + a + '\n\x60\x60\x60', a].join('\n\n'), {
      sessionMention: { ...mentionOptions().sessionMention, rendered: (id, raw) => { tokens.push([id, raw]); } },
    });
    expect(tokens).toEqual([[A, a], [B, b], [A, a]]);
    expect(buttonCount(html)).toBe(tokens.length);
    expect(html.match(/aria-keyshortcuts="Shift\+F10"/g)).toHaveLength(tokens.length);
  });

  it('leaves raw tokens untouched when no sessionMention option is supplied', () => {
    const html = renderMarkdown(`See @session:${A}.`);
    expect(buttonCount(html)).toBe(0);
    expect(html).toContain(`@session:${A}`);
  });

  it('never links tokens inside inline code or fenced code blocks', () => {
    const html = renderMarkdown(
      [
        `Inline \`@session:${A}\` stays plain and @session:${B} links.`,
        '',
        '```',
        `@session:${A}`,
        '```',
      ].join('\n'),
      mentionOptions(),
    );
    expect(buttonCount(html)).toBe(1);
    expect(html).toContain(`data-session-id="${B}"`);
    // The code spans keep the raw token text.
    expect(html).toContain(`<code>@session:${A}</code>`);
    expect(html).toContain(`@session:${A}</code>`);
    expect(html).not.toContain(`data-session-id="${A}"`);
  });

  it('does not link malformed, embedded, email, URL or path-like tokens', () => {
    const cases = [
      `foo@session:${A}`,
      `@@session:${A}`,
      `/@session:${A}`,
      `x-@session:${A}`,
      `@session:${A}-extra`,
      `@session:${A}/path`,
      `@session:${A}_x`,
      `@session:${A}extra`,
      `@session:${A.slice(0, -1)}`,
      `https://host/@session:${A}`,
      `@SESSION:${A}`,
    ];
    for (const sample of cases) {
      const html = renderMarkdown(sample, mentionOptions());
      expect(buttonCount(html), sample).toBe(0);
      expect(html.toLowerCase(), sample).toContain('@session:');
    }
  });

  it('keeps links intact: a mention inside link text stays raw text (no nested buttons)', () => {
    const html = renderMarkdown(`[see @session:${A}](https://example.com "Docs")`, mentionOptions());
    expect(buttonCount(html)).toBe(0);
    expect(html).toContain('href="https://example.com"');
    expect(html).toContain(`see @session:${A}`);
    expect(html).not.toMatch(/<a[^>]*>[\s\S]*<button/);
    // A mention after the link still becomes a chip.
    const after = renderMarkdown(`[docs](https://example.com) @session:${A}`, mentionOptions());
    expect(buttonCount(after)).toBe(1);
    expect(after).toContain('</a>');
  });

  it('escapes untrusted session titles and keeps raw HTML in the source inert', () => {
    const evilTitle = '<img src=x onerror=alert(1)></span><script>alert(2)</script>';
    const html = renderMarkdown(`@session:${A}`, mentionOptions({ [A]: evilTitle }));
    expect(buttonCount(html)).toBe(1);
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<script');
    expect(html).not.toContain('onerror=alert(1)>');
    expect(html).toContain('&lt;img src=x onerror=alert(1)&gt;');
    // Inline raw HTML around a mention is escaped, never trusted; the mention
    // itself still links. Block-level raw HTML stays one inert escaped block.
    const source = renderMarkdown(
      `<span onclick="alert(1)">@session:${A}</span>`,
      mentionOptions(),
    );
    expect(buttonCount(source)).toBe(1);
    expect(source).toContain('&lt;span onclick="alert(1)"&gt;');
    expect(source).not.toMatch(/<span[^>]*onclick/i);
    const block = renderMarkdown(`<div onclick="alert(1)">@session:${A}</div>`, mentionOptions());
    expect(buttonCount(block)).toBe(0);
    expect(block).toContain('&lt;div onclick=&quot;alert(1)&quot;&gt;');
    expect(block).not.toMatch(/<div[^>]*onclick/i);
    expect(block).toContain(`@session:${A}`);
  });

  it('links multiple mentions around punctuation and emphasis', () => {
    const html = renderMarkdown(
      `(@session:${A}), **@session:${B}** and *@session:${A}*.`,
      mentionOptions({ [A]: 'Alpha', [B]: 'Beta' }),
    );
    expect(buttonCount(html)).toBe(3);
    expect(html).toMatch(/\(<button[^>]*data-session-id="550e8400[^>]*>[\s\S]*?<\/button>\), <strong>/);
    expect(html).toContain('<strong><button');
    expect(html).toContain('<em><button');
  });
});
