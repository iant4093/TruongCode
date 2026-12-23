// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useFileViewerKeys } from '../lib/fileViewerKeys';
import { registerDiagram } from '../lib/mermaidView';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('defers viewer capture only to its own registered, still connected diagram', () => {
  const close = vi.fn();
  const find = vi.fn(() => false);
  function Viewer() {
    const panel = useRef<HTMLDivElement>(null);
    useFileViewerKeys({ panel, onClose: close, handleFind: find });
    return createElement('div', { ref: panel }, createElement('button'));
  }
  const container = document.createElement('div');
  const dialog = document.createElement('div');
  dialog.dataset.mermaidLightbox = '';
  const child = document.createElement('button');
  dialog.appendChild(child);
  document.body.append(container, dialog);
  const root = createRoot(container);
  const escape = (target: Element) => target.dispatchEvent(new KeyboardEvent('keydown', {
    key: 'Escape', bubbles: true, cancelable: true,
  }));
  try {
    act(() => root.render(createElement(Viewer)));
    const origin = container.querySelector('button')!;
    // Ordinary content cannot release the viewer trap by copying an attribute.
    expect(escape(child)).toBe(false);
    const wrong = registerDiagram(dialog, child);
    expect(escape(child)).toBe(false);
    wrong();
    const release = registerDiagram(dialog, origin);
    expect(escape(child)).toBe(true);
    expect(close).toHaveBeenCalledTimes(2);
    expect(find).toHaveBeenCalledTimes(2);
    expect(escape(origin)).toBe(false);
    release();
    expect(escape(child)).toBe(false);
    expect(close).toHaveBeenCalledTimes(4);
    expect(find).toHaveBeenCalledTimes(4);
  } finally {
    act(() => root.unmount());
    container.remove();
    dialog.remove();
  }
});
