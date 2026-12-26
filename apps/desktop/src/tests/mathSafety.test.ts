// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { formulaPlan, safeFormula } from '../lib/mathFormula';
import { mathMarkup } from '../lib/mathMarkup';
import { renderMarkdown, sanitizeHtml } from '../lib/markdown';

const ns = 'http://www.w3.org/1998/Math/MathML';
const xml = (body: string) => '<span class="katex"><math xmlns="' + ns + '">' + body + '</math></span>';

it('rebuilds a bounded MathML tree without text annotations or a wider Markdown sanitizer', () => {
  const source = xml('<semantics><mfrac><mi>x</mi><mn>2</mn></mfrac>' +
    '<annotation encoding="application/x-tex">secret</annotation></semantics>');
  const tree = mathMarkup(source, document, false)!;
  expect(tree.namespaceURI).toBe(ns);
  expect(tree.getAttribute('display')).toBe('inline');
  expect(tree.querySelector('mfrac')?.namespaceURI).toBe(ns);
  expect(tree.textContent).toBe('x2');
  expect(tree.outerHTML).not.toContain('secret');
  expect(sanitizeHtml(source)).not.toContain('<math');
});

it('rejects styles, URLs, executable or foreign content, and oversized output even from a renderer', () => {
  for (const body of [
    '<mi onclick="evil">x</mi>', '<mi href="https://outside">x</mi>', '<mstyle style="color:red">a</mstyle>',
    '<mi mathcolor="red">x</mi>', '<mi><a>link</a></mi>', '<semantics><annotation-xml/></semantics>',
    '<mi xmlns="http://www.w3.org/1999/xhtml">x</mi>', '<script>evil</script>', '<mglyph src="secret"/>',
    '<mi width="9000em">x</mi>', '<mn>1\u202e2</mn>', '<mo>&not_an_entity;</mo>',
    '<mrow>'.repeat(60) + '<mi>x</mi>' + '</mrow>'.repeat(60),
    '<mi>x</mi>'.repeat(1000), '<mi>' + 'x'.repeat(4097) + '</mi>',
  ]) expect(mathMarkup(xml(body), document, true), body.slice(0, 80)).toBeNull();
  expect(mathMarkup('<!DOCTYPE math>' + xml('<mi>x</mi>'), document, true)).toBeNull();
});

it('rejects macros, control changes and excessive nesting before loading the renderer', () => {
  for (const tex of [
    '\\htmlData{x=y}{foo}', '\\class{custom}{x}', '\\def\\x{n}', '\\newcommand{\\z}{x}',
    '\\catcode{1}', '\\global\\let\\foo=\\x', '\\href{bad}{x}', '\\color{red}{x}', '\\includegraphics{x}',
    '\\rule{100em}{1em}', '\\input{file}', '{'.repeat(33) + 'x' + '}'.repeat(33), 'x'.repeat(2049),
  ]) expect(safeFormula(tex), tex.slice(0, 80)).toBe(false);
  expect(safeFormula('\\left\\{x\\right\\}')).toBe(true);
});

it('keeps a bounded total across Markdown segments and skips inline markup inside a fenced language', () => {
  const formulas = formulaPlan();
  for (let i = 0; i < 15; i++) renderMarkdown('$$' + 'a'.repeat(2000) + '$$', { formulas });
  expect(formulas.entries).toHaveLength(8);
  const next = formulaPlan();
  const rendered = renderMarkdown('~~~ts\nconst price = "$f(x)$";\n~~~\n\n$\nx+1\n$\n\n\\[y=2\\]', { formulas: next });
  expect(rendered).toContain('data-code-copy');
  expect(next.entries.map(item => [item.tex.trim(), item.display])).toEqual([['x+1', true], ['y=2', true]]);
});
