// @vitest-environment jsdom
import { expect, it, vi } from 'vitest';
import { readHtml } from '../lib/htmlReader';

it('decodes visible inline prose without copying markup, URLs, IDs, styles or event attributes', () => {
  const text = '<!doctype html><HTML lang="en"><head><title>ignored</title></head><body>' +
    '<h2 id="ignored">Build <strong>&amp;</strong> test</h2>\r\n' +
    '<p onclick="ignored"> Run\t<a href="ignored">checks</a> &lt;script&gt; &#x1F600; </p>' +
    '<blockquote> Note: <em>safe</em></blockquote><pre>\n  a\t b\r\n c<br>d</pre>' +
    '<ul><li>One</li><li>Two</li></ul><table><tr><th>Name</th><td><b>Last</b> run</td></tr>' +
    '<tr><td></td><td>Today&nbsp;only</td></tr></table></body></html>';
  expect(readHtml(text, false)).toEqual({ blocks: [
    { tag: 'h2', text: 'Build & test' }, { tag: 'p', text: 'Run checks <script> 😀' },
    { tag: 'blockquote', text: 'Note: safe' }, { tag: 'pre', text: '  a\t b\n c\nd' },
    { tag: 'li', text: 'One' }, { tag: 'li', text: 'Two' },
    { tag: 'table', rows: [
      [{ header: true, text: 'Name' }, { header: false, text: 'Last run' }],
      [{ header: false, text: '' }, { header: false, text: 'Today\u00a0only' }],
    ] },
  ] });
});

it('discards undisplayed subtrees, form values, controls, metadata, resources and alternate content', () => {
  const source = [
    'title', 'style', 'script', 'noscript', 'template', 'textarea', 'select', 'button', 'output', 'form',
    'iframe', 'svg', 'math', 'object', 'picture', 'audio', 'video', 'canvas', 'dialog',
  ].map((name) => '<' + name + '>omitted</' + name + '>').join('') +
    '<input value="omitted"><img src="omitted" alt="omitted"><!-- omitted -->' +
    '<details><summary>Summary</summary>omitted</details><details open><p>Detail</p></details>' +
    '<dialog open><p>Visible</p></dialog><p>End</p>';
  expect(readHtml(source, false).blocks).toEqual([
    { tag: 'p', text: 'Summary' }, { tag: 'p', text: 'Detail' },
    { tag: 'p', text: 'Visible' }, { tag: 'p', text: 'End' },
  ]);
});

it.each([
  'hidden', 'hidden="until-found"', 'aria-hidden="TRUE"', 'inert', 'popover', 'contenteditable',
  'style="display: none !important"', 'style="visibility: hidden"', 'style="visibility:collapse"',
  'style="opacity: 0"', 'style="content-visibility: hidden"', 'class="d-none"', 'class="sr-only"',
  'class="visually-hidden"', 'class="aside hidden" id="ignore"',
])('preserves the omission of %s on the original document, body and descendants', (attribute) => {
  for (const tag of ['html', 'BODY', 'section']) {
    const input = '<' + tag + ' ' + attribute + '><div>ignored</div></' + tag + '>';
    expect(readHtml(input, false).blocks, input).toEqual([]);
  }
});

it('only uses inert template contents and refuses document-dependent fallback parsing', () => {
  const create = document.createElement.bind(document);
  const spy = vi.spyOn(document, 'createElement').mockImplementation((name) => {
    const element = create(name);
    if (name === 'template') Object.defineProperty(element, 'content', { value: document.createDocumentFragment() });
    return element;
  });
  try {
    const result = readHtml('<p>Private</p>', false);
    expect(result.blocks).toEqual([]);
    expect(result.problem).toContain('unavailable');
    expect(spy.mock.calls).toEqual([['template']]);
  } finally {
    spy.mockRestore();
  }
});

it('supports the complete byte limit and refuses clipped or over-complex input without partial results', () => {
  const max = 512 * 1024;
  const sample = 'é'.repeat(max / 2);
  expect(readHtml(sample, false).blocks[0]).toEqual({ tag: 'p', text: sample });
  expect(readHtml(sample, true).problem).toContain('part');
  for (const input of [
    sample + 'a', 'a'.repeat(max + 1), '<'.repeat(32769),
    '<div>'.repeat(97) + 'limit', '<p>a</p>'.repeat(4097),
    '<table><tr>' + '<td>x</td>'.repeat(33), '<table>' + '<tr><td>row</td></tr>'.repeat(513),
    '<table><tr><td><table><tr><td>Nested</td></tr></table></td></tr></table>',
  ]) {
    const result = readHtml(input, false);
    expect(result.blocks).toEqual([]);
    expect(result.problem).toContain('limits');
  }
});

it('handles incomplete tags without treating an unterminated script or comment as text', () => {
  for (const ending of ['<!-- hidden', '<script>hidden', '<style>hidden', '<div hidden>hidden']) {
    expect(readHtml('<p>Text<br>more</p>' + ending, false).blocks).toEqual([
      { tag: 'p', text: 'Text' }, { tag: 'p', text: 'more' },
    ]);
  }
});
