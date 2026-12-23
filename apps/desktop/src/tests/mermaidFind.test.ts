// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it } from 'vitest';
import { currentDrawing, indexMermaid, naturalDiagramWidth, renderedDiagram } from '../lib/mermaidFind';
import { searchFile } from '../lib/fileSearch';

let root: HTMLDivElement;
const original = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
beforeEach(() => {
  root = document.createElement('div');
  document.body.append(root);
  Object.defineProperty(Range.prototype, 'getBoundingClientRect', {
    configurable: true,
    value(this: Range) {
      return this.startContainer.parentElement!.closest('text')!.getBoundingClientRect();
    },
  });
});
afterEach(() => {
  root.remove();
  if (original) Object.defineProperty(Range.prototype, 'getBoundingClientRect', original);
  else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
});

function drawing(labels: string) {
  root.innerHTML = '<figure data-mermaid-state="ready"><div data-mermaid-svg>' +
    '<svg xmlns="http://www.w3.org/2000/svg">' + labels + '</svg></div></figure>';
  const svg = renderedDiagram(root)!;
  svg.getBoundingClientRect = () => new DOMRect(0, 0, 600, 360);
  for (const node of svg.querySelectorAll('text')) {
    const left = Number(node.getAttribute('x') ?? 0);
    node.getBoundingClientRect = () => new DOMRect(left, 20, left === 100 ? 0 : 30, 16);
  }
  return { root, svg };
}

it('indexes actual words across nested spans and wrapped rows without joining labels', () => {
  const scene = drawing('<text><tspan x="0"><tspan>Build</tspan><tspan> package</tspan></tspan>' +
    '<tspan x="0"><tspan>and</tspan><tspan> release</tspan></tspan></text>' +
    '<text>Résumé Straße</text><text>QA &#x1F9EA;</text><text>re<tspan>try</tspan></text>');
  const index = indexMermaid(scene);
  expect(index.partial).toBe(false);
  expect(index.lines).toEqual(['Build package and release', 'Résumé Straße', 'QA 🧪', 'retry']);
  function range(query: string) {
    const hit = searchFile(index.lines, query).at(0);
    return hit ? index.range(hit)?.toString() : null;
  }
  expect(range('Build package')).toBe('Build package');
  expect(range('package and rel')).toBe('packageand rel');
  expect(range('Resume strasse')).toBe('Résumé Straße');
  expect(range('🧪')).toBe('🧪');
  expect(range('retry')).toBe('retry');
  expect(range(' ')).toBe(' ');
  expect(range('release Résumé')).toBeNull();
  expect(index.range({ line: 1, start: 0, end: 200 })).toBeNull();
});

it('omits invisible labels, shape definitions, titles and metadata, retaining distinct repeated labels', () => {
  const scene = drawing('<title>title</title><desc>description</desc><defs><text>definition</text></defs>' +
    '<symbol><text>symbol</text></symbol><metadata><text>metadata</text></metadata>' +
    '<text id="internal" class="node" aria-label="alt">Visible</text><text>Visible</text>' +
    '<text x="50">Visible</text><text x="100">no width</text><text x="620">outside drawing</text>' +
    '<g aria-hidden="true"><text>annotation</text></g><text style="opacity:0">transparent</text>' +
    '<text style="visibility:hidden">hidden</text><text style="fill:none">no fill</text>' +
    '<g style="display:none"><text>not displayed</text></g><g style="filter:opacity(0)"><text>filtered</text></g>' +
    '<text style="fill-opacity:0">no paint</text><text>Before<tspan hidden>ignored</tspan>After</text>');
  expect(indexMermaid(scene).lines).toEqual(['Visible', 'Visible', 'Before', 'After']);
});

it('keeps only the live, visible standalone drawing and invalidates detached or edited text ranges', () => {
  const scene = drawing('<text>First</text>');
  const index = indexMermaid(scene);
  const hit = { line: 1, start: 0, end: 5 };
  expect(currentDrawing(scene)).toBe(true);
  expect(index.range(hit)?.toString()).toBe('First');
  scene.svg.querySelector('text')!.firstChild!.nodeValue = 'Fresh';
  expect(index.range(hit)).toBeNull();
  root.toggleAttribute('inert', true);
  expect(currentDrawing(scene)).toBe(false);
  expect(indexMermaid(scene).lines).toEqual([]);
  root.toggleAttribute('inert', false);
  const other = drawing('<text>Second</text>');
  expect(currentDrawing(scene)).toBe(false);
  expect(currentDrawing(other)).toBe(true);
  expect(indexMermaid(scene).lines).toEqual([]);
  const current = indexMermaid(other);
  root.remove();
  expect(current.range(hit)).toBeNull();
});

it('bounds expanded text and refuses non-finite, zero or oversized actual dimensions', () => {
  const scene = drawing('<text>Visible</text><text>' + 'x'.repeat(65536) + '</text><text>Later</text>');
  expect(indexMermaid(scene)).toMatchObject({ lines: ['Visible'], partial: true });
  for (const [width, height, result] of [
    [6696.25, 57, 6697], [0, 1, null], [1, -1, null], [32_769, 1, null], [1, 32769, null],
    [8000, 8000, null], [Infinity, 4, null], [2, NaN, null],
  ]) {
    Object.defineProperty(scene.svg, 'viewBox', { configurable: true, value: { baseVal: { width, height } } });
    expect(naturalDiagramWidth(scene.svg)).toBe(result);
  }
});
