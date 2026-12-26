// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { MarkdownView } from '../components/MarkdownView';
import { MarkdownFilePreview } from '../components/MarkdownFilePreview';
import { indexMarkdown } from '../lib/markdownFind';
import { selectedMarkdown } from '../lib/markdownQuote';
import { createTranscriptScanner } from '../lib/findDom';

const writeText = vi.fn();
const previous = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
let host: HTMLElement;
let root: Root;
const slots = () => [...host.querySelectorAll<HTMLElement>('[data-md-formula]')];
const visuals = () => [...host.querySelectorAll<HTMLElement>('.md-formula-host')];
const formula = (index = 0) => visuals()[index]?.shadowRoot?.querySelector('math');
const button = (part: string) => visuals()[0]!.shadowRoot!.querySelector<HTMLButtonElement>('[part=' + part + ']')!;
function render(text: string, math = true) {
  act(() => root.render(createElement(MarkdownView, { text, math })));
}
async function ready(count = 1) {
  await vi.waitFor(() => expect(visuals()).toHaveLength(count));
}
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
  writeText.mockReset().mockResolvedValue(undefined);
  host = document.createElement('article');
  host.className = 'turn';
  host.dataset.turnId = 'q';
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  document.getSelection()?.removeAllRanges();
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  if (previous) Object.defineProperty(navigator, 'clipboard', previous);
  else Reflect.deleteProperty(navigator, 'clipboard');
});

it('enables only completed formulas and preserves precise inline, display and fenced source', async () => {
  const text = 'Try $x^2$ and \\(\\frac{1}{2}\\).\n\n$$\n\\sqrt{y}\n$$\n\n\\[a \\times b\\]\n\n~~~math\nx+y\n~~~\n\n~~~latex\n\\pi\n~~~';
  render(text, false);
  expect(slots()).toHaveLength(0);
  render(text);
  await ready(6);
  expect(slots().map(slot => slot.textContent)).toEqual([
    '$x^2$', '\\(\\frac{1}{2}\\)', '$$\n\\sqrt{y}\n$$', '\\[a \\times b\\]', 'x+y', '\\pi',
  ]);
  expect(formula()?.querySelector('msup')).toBeTruthy();
  expect(formula(1)?.querySelector('mfrac')).toBeTruthy();
  expect(formula(2)?.querySelector('msqrt')).toBeTruthy();
  expect(formula(2)?.getAttribute('display')).toBe('block');
  expect(formula(3)?.getAttribute('display')).toBe('block');
  expect(formula(4)?.getAttribute('display')).toBe('block');
  expect(formula(5)?.getAttribute('display')).toBe('block');
  expect(writeText).not.toHaveBeenCalled();
});

it('excludes currency, shell variables, escapes, ordinary fences, links, unfinished text and HTML', () => {
  const backtick = String.fromCharCode(96);
  render([
    'Buy $5 or $10 today. $12.50$ USD. Set $HOME and $PATH.',
    '\\$escaped$ ' + backtick + '$code$' + backtick,
    '[$inside$](./docs.md) ![$img$](asset.png)',
    '<span data-md-formula="0">not markup</span>',
    '~~~sh\necho "$a$"\n~~~', '$open', '~~~math\nx^2',
  ].join('\n\n'));
  expect(slots()).toHaveLength(0);
  expect(host.querySelectorAll('.md-code-copy')).toHaveLength(2);
  expect(host.querySelector('a')?.textContent).toBe('$inside$');
  expect(host.textContent).toContain('$escaped$');
});

it('recognizes math between CJK characters, split paragraphs and fenced attributes without changing the source', async () => {
  render(['因此$x^2$是正数。', '$$\na+b\n\n=c\n$$', '- Note:\n\n  ~~~LaTeX title="Example"\n  a^2\n  ~~~',
    '$5/$6 or $5-$10 · $HOME/$USER · $PATH:$HOME'].join('\n\n'));
  await ready(3);
  expect(slots().map(slot => slot.textContent)).toEqual(['$x^2$', '$$\na+b\n\n=c\n$$', 'a^2']);
  expect(formula(1)?.getAttribute('display')).toBe('block');
  expect(slots()[2]?.closest('li')).toBeTruthy();
  expect(host.textContent).toContain('$5/$6 or $5-$10 · $HOME/$USER · $PATH:$HOME');
});

it('keeps a complete but unsupported fenced formula as copyable code', async () => {
  render('~~~math\n\\notacommand{x}\n~~~');
  await ready();
  expect(formula()).toBeNull();
  expect(slots()[0]?.querySelector('code')?.textContent).toBe('\\notacommand{x}');
  expect(button('toggle')).toBeNull();
  button('copy').click();
  await vi.waitFor(() => expect(writeText).toHaveBeenCalledExactlyOnceWith('\\notacommand{x}'));
});

it('keeps unsupported commands, oversized input and a failed render as source with no active markup', async () => {
  const unsafe = [
    '\\href{https://other.org}{x}', '\\includegraphics{remote.png}', '\\htmlClass{bad}{x}',
    '\\htmlStyle{display:none}{text}', '\\def\\x{\\x}\\x', '\\unknown{foo}', 'x'.repeat(2800),
  ];
  const text = [...unsafe, 'y_1'].map(code => '$$' + code + '$$').join('\n\n');
  render(text);
  await ready();
  expect(formula()?.querySelector('msub')).toBeTruthy();
  for (const code of unsafe) expect(host.textContent).toContain(code);
  expect(host.querySelector('img,a,iframe,script,[style],[onclick]')).toBeNull();
  expect(formula()?.querySelector('annotation,style,[href],[style]')).toBeNull();
});

it('keeps rendered markup outside search and quote text and copies only by an explicit live action', async () => {
  const text = 'One $x^2$ here.';
  const file = { path: 'docs/notes.md', dir: 'docs', name: 'notes.md', extension: 'md',
    language: 'Markdown', binary: false, truncated: false, mtime_ms: 1, content: text, size: text.length };
  act(() => root.render(createElement(MarkdownFilePreview, { text, file, mermaid: true,
    ready: () => true, revision: 'one', workspace: '/work', onClick: vi.fn() })));
  await ready();
  const body = host.querySelector<HTMLElement>('.md-body')!;
  expect(indexMarkdown(body).lines).toEqual([text]);
  document.getSelection()!.selectAllChildren(body.querySelector('p')!);
  expect(selectedMarkdown(body)?.text).toBe(text);
  document.getSelection()!.removeAllRanges();
  button('toggle').click();
  expect(slots()[0]!.dataset.view).toBe('source');
  const copy = button('copy');
  copy.click();
  await vi.waitFor(() => expect(copy.textContent).toBe('Copied'));
  expect(writeText).toHaveBeenCalledExactlyOnceWith('x^2');
  button('toggle').click();
  expect(slots()[0]!.dataset.view).toBe('rendered');
  render('replacement');
  copy.click();
  expect(writeText).toHaveBeenCalledTimes(1);
  expect(visuals()).toHaveLength(0);
});

it('bounds one document, skips stale markup and does not duplicate transcript Find hits', async () => {
  const text = Array(120).fill('$z^2$').join(' ');
  render('Old $x^2$.');
  const stale = slots()[0]!;
  render(text);
  await ready(32);
  expect(stale.querySelector('.md-formula-host')).toBeNull();
  expect(slots()).toHaveLength(32);
  expect(host.textContent?.trim()).toBe(text);
  const rects = Object.getOwnPropertyDescriptor(Range.prototype, 'getClientRects');
  try {
    Object.defineProperty(Range.prototype, 'getClientRects', { configurable: true, value: () => [] });
    expect(createTranscriptScanner('$z^2$')(host, host, 0, true).total).toBe(120);
  } finally {
    if (rects) Object.defineProperty(Range.prototype, 'getClientRects', rects);
    else Reflect.deleteProperty(Range.prototype, 'getClientRects');
  }
});

it('ignores a late visibility notification for a retired document and coalesces duplicate entries', async () => {
  const calls: ((target: HTMLElement) => void)[] = [];
  vi.stubGlobal('IntersectionObserver', class {
    constructor(callback: (entries: { target: HTMLElement; isIntersecting: boolean }[]) => void) {
      calls.push(target => callback(Array(2).fill({ target, isIntersecting: true })));
    }
    observe() {}
    unobserve() {}
    disconnect() {}
  });
  render('First $a^2$.');
  const old = slots()[0]!;
  render('Second $b^2$ and $c^2$.');
  expect(visuals()).toHaveLength(0);
  calls[0]!(old);
  calls[1]!(slots()[0]!);
  await ready();
  button('toggle').focus();
  calls[1]!(slots()[1]!);
  await ready(2);
  expect(old.querySelector('.md-formula-host')).toBeNull();
  expect(slots().map(node => node.childElementCount)).toEqual([2, 2]);
  expect(document.activeElement).toBe(visuals()[0]);
});
