// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import { renderMarkdown } from '../lib/markdown';
import { StreamingMarkdown } from '../lib/streamingMarkdown';

function preview() {
  const root = document.createElement('div');
  const view = new StreamingMarkdown(root);
  const append = (source: string, selected = false) => {
    expect(view.append(source)).toBe(true);
    return view.promote(() => selected);
  };
  return { root, view, append };
}

describe('completed streaming paragraphs', () => {
  it.each([
    'Use **strong**, _emphasis_, ~~old~~ and \x60code\x60.',
    'Safe **nested _text_** and a literal \\*asterisk\\*',
    'Unicode 🍐 and 測試\nwith a soft line break',
    'First  \r\nnext & final',
  ])('matches the settled paragraph for %s', (source) => {
    const { root, view, append } = preview();
    append(source + '\r\n\r\n');
    expect(root.children).toHaveLength(0);
    append(source + '\r\n\r\nNext **chunk');
    expect(root.querySelector('p')?.outerHTML).toBe(renderMarkdown(source).trim());
    expect(view.tail.data).toBe('Next **chunk');
    expect(root.querySelectorAll('button, a, img, svg, [style], [onclick]')).toHaveLength(0);
  });

  it('keeps earlier nodes and the pending tail stable for arbitrarily divided boundaries', () => {
    const { root, view, append } = preview();
    const first = 'First **part**\n\nS';
    append(first);
    const strong = root.querySelector('strong');
    const tail = view.tail;
    const rest = 'econd _piece_\r\n\r\nThird *pending';
    for (let i = 0; i <= rest.length; i++) append(first + rest.slice(0, i));
    expect(root.querySelectorAll('p')).toHaveLength(2);
    expect(root.querySelector('strong')).toBe(strong);
    expect(root.querySelector('em')?.textContent).toBe('piece');
    expect(root.lastChild).toBe(tail);
    expect(tail.data).toBe('Third *pending');
    expect(view.append('Replacement')).toBe(false);
    expect(tail.data).toBe('Third *pending');
  });

  it.each([
    '~~~mermaid\nflowchart TD\nA --> B\n~~~', '\x60\x60\x60ts\nrun()\n\x60\x60\x60',
    '    indented', '1. list', '> quote', '# heading', 'Title\n---',
    'a | b\n--- | ---\nA | B', '<img src=x onerror="alert(1)">',
    '[ref]', '[ref]: docs', '[name](https://example.test)', '![photo](data:image/svg+xml,abc)',
    'www.example.test', 'https://example.test', 'mail@example.test',
    '@session:bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb', 'a &amp; b', '$$\nx + y\n$$',
  ])('leaves an ambiguous or interactive block and all its successors raw for %s', (block) => {
    const { root, view, append } = preview();
    const source = block + '\n\nStill **raw**\n\nEnd';
    append(source);
    expect(root.children).toHaveLength(0);
    expect(view.tail.data).toBe(source);
    append(source + '\n\nMore **content**\n\nAgain');
    expect(root.children).toHaveLength(0);
  });

  it('bounds preview work without losing the remaining raw source', () => {
    const { root, view, append } = preview();
    const long = 'x'.repeat(8192) + '\n\nLater **words**\n\nEnd';
    append('Safe **prefix**\n\n' + long);
    expect(root.querySelector('strong')?.textContent).toBe('prefix');
    expect(view.tail.data).toBe(long);
    const many = preview();
    const source = 'word\n\n'.repeat(1800) + 'tail';
    many.append(source);
    const paragraphs = many.root.querySelectorAll('p').length;
    expect(paragraphs).toBeGreaterThan(0);
    expect(paragraphs).toBeLessThan(1800);
    expect(many.view.tail.data).toBe(source.slice(paragraphs * 'word\n\n'.length));
  });
});


describe('live assistant UI sketches', () => {
  function stream() {
    const root = document.createElement('div');
    const view = new StreamingMarkdown(root, true);
    let text = '';
    const add = (delta: string, selected?: Text) => {
      text += delta;
      expect(view.append(text)).toBe(true);
      return view.promote(node => node === selected);
    };
    return { root, view, add };
  }

  it('only adds complete parts across split delimiters, CRLF, Unicode and partial lines', () => {
    const { root, view, add } = stream();
    const first = 'Here is **one**.\n\n\x60\x60\x60ui\r\nscreen Account\r\n';
    for (const c of first) add(c);
    const screen = root.querySelector('.ui-screen');
    expect(root.querySelector('strong')?.textContent).toBe('one');
    expect(screen?.textContent).toBe('Account');
    add('  item {done} Signed ');
    expect(root.querySelector('.ui-item')).toBeNull();
    for (const c of 'in · 🏠\r\n  toggle {off} Email\n') add(c);
    expect(root.querySelector('.ui-screen')).toBe(screen);
    expect(screen?.querySelector('.ui-detail')?.textContent).toBe('🏠');
    expect(screen?.querySelector('.ui-switch-off')?.textContent).toBe('Off');
    expect(view.tail.data).toBe('');
    add('\x60\x60\x60\nNow _two_.\n\nAfter');
    expect(root.querySelector('em')?.textContent).toBe('two');
    expect(view.tail.data).toBe('After');
    expect(root.querySelector('em')?.compareDocumentPosition(screen!)! & Node.DOCUMENT_POSITION_PRECEDING).toBeTruthy();
    expect(root.querySelectorAll('button, a, input, img, [style],[tabindex]')).toHaveLength(0);
  });

  it('retains an existing selection while later lines invalidate the sketch, then restores every byte', () => {
    const { root, view, add } = stream();
    const first = '~~~ui\nbox Status\n  title First\n';
    expect(add(first, view.tail)).toBe(false);
    expect(root.children).toHaveLength(0);
    expect(add('')).toBe(true);
    const title = root.querySelector('.ui-title span')!.firstChild as Text;
    expect(add('  unsupported action\n', title)).toBe(false);
    expect(add('  field Later\n~~~\n', title)).toBe(false);
    expect(root.contains(title)).toBe(true);
    expect(add('')).toBe(true);
    expect(view.tail.data).toBe(first + '  unsupported action\n  field Later\n~~~\n');
    expect(root.children).toHaveLength(0);
  });

  it('holds nested literal examples raw and rejects over-budget lines and depth', () => {
    for (const source of [
      '~~~~md\n~~~ui\nbox Literal\n~~~\n~~~~\n',
      '> Quote\n\n~~~ui\nbox Example\n',
      '~~~ui\nbox\n  text ' + 'x'.repeat(2200),
      '~~~ui\nbox\n  box\n    box\n      box\n        box\n',
      '~~~ui\n' + 'rule\n'.repeat(121),
      '~~~ui\ntext safe\n  item hidden\n',
      '~~~ui\nbox\n  title x\u202e\n',
    ]) {
      const { root, view, add } = stream();
      expect(add(source)).toBe(true);
      expect(root.querySelector('.ui-sketch')).toBeNull();
      expect(view.tail.data).toBe(source);
    }
  });

  it('preserves sibling order and never promotes a ninth fence in the same reply', () => {
    const { root, view, add } = stream();
    const fences = Array.from({ length: 9 }, (_, i) => '~~~ui\nbox ' + i + '\n~~~\n');
    add(fences.join(''));
    expect(Array.from(root.querySelectorAll('.ui-box'), n => n.textContent)).toEqual(
      Array.from({ length: 8 }, (_, i) => String(i)),
    );
    expect(view.tail.data).toBe(fences[8]);
  });
});
