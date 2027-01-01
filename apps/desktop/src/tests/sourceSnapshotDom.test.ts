// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import { SourceSnapshot, type SnapshotFindHandle } from '../components/SourceSnapshot';
import { effectiveKeymap } from '../lib/keymap';
import { snapshotLine } from '../lib/fileSnapshot';

function projection() {
  const panel = document.createElement('section');
  const wrap = panel.appendChild(document.createElement('div'));
  const code = wrap.appendChild(document.createElement('div'));
  wrap.className = 'file-viewer-code-wrap';
  wrap.getBoundingClientRect = () => new DOMRect(0, 0, 300, 110);
  code.className = 'file-viewer-code';
  let probes = 0;
  const rows = Array.from({ length: 8192 }, (_, i) => {
    const row = code.appendChild(document.createElement('div'));
    row.dataset.line = String(i + 1);
    row.className = 'file-viewer-line';
    row.getBoundingClientRect = () => {
      probes++;
      return new DOMRect(0, i * 10 - 42000, 300, 10);
    };
    return row;
  });
  return { panel, rows, count: () => probes };
}

describe('keeping the visible source location', () => {
  it('keeps Find in the read-only pane but ignores reflow after its owner has left', async () => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    const container = document.body.appendChild(document.createElement('div'));
    const root = createRoot(container);
    const old = Object.getOwnPropertyDescriptor(Range.prototype, 'getBoundingClientRect');
    const findRef = { current: null as SnapshotFindHandle | null };
    const reopen = vi.fn();
    const showTree = vi.fn();
    let owner = true;
    try {
      act(() => root.render(createElement(SourceSnapshot, {
        snapshot: { line: 1, file: {
          path: 'sample.txt', name: 'sample.txt', dir: '', extension: 'txt', language: null,
          size: 15, mtime_ms: 1, binary: false, truncated: false, content: 'text and needle',
        } },
        wrapLines: true, onWrapLinesChange: vi.fn(), keymap: effectiveKeymap({}, false),
        active: () => owner, findRef, reopen, showTree,
      })));
      const pane = container.querySelector<HTMLElement>('.file-viewer-code-wrap')!;
      let width = 480;
      const view = () => new DOMRect(90, 50, width, 220);
      pane.getBoundingClientRect = view;
      let top = 145;
      const hit = () => new DOMRect(125, top - pane.scrollTop, 50, 17);
      Object.defineProperty(Range.prototype, 'getBoundingClientRect', { configurable: true, value: hit });
      let resize: (() => void) | undefined;
      vi.stubGlobal('ResizeObserver', class {
        constructor(private callback: () => void) {}
        observe(node: Element) { if (node === pane) resize = this.callback; }
        disconnect() { if (resize === this.callback) resize = undefined; }
      });
      const reflow = () => act(async () => {
        width -= 48;
        top += 320;
        resize!();
        await new Promise<void>(done => requestAnimationFrame(() => done()));
      });
      act(() => findRef.current!.focus());
      const field = container.querySelector<HTMLInputElement>('.file-find-bar input')!;
      act(() => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'needle');
        field.dispatchEvent(new Event('input', { bubbles: true }));
      });
      expect(container.querySelector('.find-match.is-current')).not.toBeNull();
      await reflow();
      expect(hit().top).toBeGreaterThan(view().top);
      expect(hit().bottom).toBeLessThan(view().bottom);
      expect(document.activeElement).toBe(field);
      const before = pane.scrollTop;
      owner = false;
      await reflow();
      expect(pane.scrollTop).toBe(before);
      expect(document.activeElement).toBe(field);
      expect(reopen).not.toHaveBeenCalled();
      expect(showTree).not.toHaveBeenCalled();
    } finally {
      act(() => root.unmount());
      container.remove();
      if (old) Object.defineProperty(Range.prototype, 'getBoundingClientRect', old);
      else Reflect.deleteProperty(Range.prototype, 'getBoundingClientRect');
      vi.unstubAllGlobals();
    }
  });

  it('preserves a small native selection through wrapping and stops following a revoked snapshot', () => {
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
    const container = document.body.appendChild(document.createElement('div'));
    const root = createRoot(container);
    const snapshot = { line: 1, file: {
      path: 'sample.txt', name: 'sample.txt', dir: '', extension: 'txt', language: null,
      size: 15, mtime_ms: 1, binary: false, truncated: false, content: 'text and needle',
    } };
    let active = true;
    const reopen = vi.fn();
    const selection = document.getSelection()!;
    const show = (wrapLines: boolean) => act(() => root.render(createElement(SourceSnapshot, {
      snapshot, wrapLines, onWrapLinesChange: vi.fn(), keymap: effectiveKeymap({}, false),
      active: () => active, findRef: { current: null }, reopen, showTree: vi.fn(),
    })));
    try {
      show(false);
      const code = container.querySelector<HTMLElement>('.file-viewer-code')!;
      code.focus();
      const frame = code.parentElement!;
      frame.getBoundingClientRect = () => new DOMRect(0, 0, 260, 180);
      const text = code.querySelector('code')!.firstChild!;
      selection.setBaseAndExtent(text, 1, text, 4);
      const range = selection.getRangeAt(0);
      const clone = range.cloneRange.bind(range);
      range.cloneRange = () => {
        const point = clone();
        point.getBoundingClientRect = () => new DOMRect(100, (code.classList.contains('is-wrapped') ? 320 : 40) -
          frame.scrollTop, 0, 16);
        return point;
      };
      act(() => { document.dispatchEvent(new Event('selectionchange')); });
      show(true);
      expect(frame.scrollTop).toBe(238);
      expect(selection.toString()).toBe('ext');
      active = false;
      show(false);
      expect(frame.scrollTop).toBe(238);
      expect(document.activeElement).toBe(code);
      expect(reopen).not.toHaveBeenCalled();
    } finally {
      selection.removeAllRanges();
      act(() => root.unmount());
      container.remove();
      vi.unstubAllGlobals();
    }
  });

  it('uses logarithmic row measurements and favors a visible selected line over a hidden jump', () => {
    const { panel, rows, count } = projection();
    expect(snapshotLine(panel)).toBe(4206);
    expect(count()).toBeLessThanOrEqual(14);
    rows[1]!.dataset.jump = '';
    expect(snapshotLine(panel)).toBe(4206);
    rows[4201]!.dataset.selected = '';
    expect(snapshotLine(panel)).toBe(4202);
    rows[4201]!.dataset.line = '1';
    expect(snapshotLine(panel)).toBe(4206);
    panel.setAttribute('inert', '');
    expect(snapshotLine(panel)).toBeNull();
    panel.removeAttribute('inert');
    panel.hidden = true;
    expect(snapshotLine(panel)).toBeNull();
    panel.replaceChildren();
    expect(snapshotLine(panel)).toBeNull();
  });
});
