// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { beginSyntaxPointer, discardSyntaxPointer, syntaxPointer } from '../lib/syntaxPointer';

let host: HTMLElement;
let root: Root;
let block: HTMLElement;
let target: HTMLElement;

function fire(type: string, destination: EventTarget = target, {
  id = 7, primary = true, button = 0, buttons = 1, relatedTarget = null as EventTarget | null,
} = {}) {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, button, buttons, relatedTarget });
  Object.defineProperties(event, { pointerId: { value: id }, isPrimary: { value: primary } });
  act(() => { destination.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(false);
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('main');
  document.body.append(host);
  root = createRoot(host);
  act(() => root.render(createElement('div', { onPointerDownCapture: beginSyntaxPointer }, createElement('code'))));
  block = host.querySelector('div')!;
  target = block.querySelector('code')!;
});
afterEach(() => {
  discardSyntaxPointer(block);
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each(['pointerup', 'pointercancel', 'lostpointercapture', 'pointerleave', 'pointerout',
  'pointermove', 'pointerdown', 'blur', 'pagehide', 'visibilitychange'])(
  'finishes a pending primary gesture once after %s', type => {
    fire('pointerdown');
    const resume = vi.fn();
    syntaxPointer(block)!.addEventListener('abort', resume);
    fire('pointerup', target, { id: 8 });
    fire('pointerout', target, { relatedTarget: block });
    fire('pointerleave', target);
    fire('pointermove');
    expect(resume).not.toHaveBeenCalled();
    if (type === 'visibilitychange') {
      vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      document.dispatchEvent(new Event(type));
    } else if (type === 'blur' || type === 'pagehide') {
      window.dispatchEvent(new Event(type));
    } else {
      fire(type, window, { buttons: 0 });
    }
    fire('pointerup');
    expect(resume).toHaveBeenCalledOnce();
    expect(syntaxPointer(block)).toBeUndefined();
  },
);

it.each(['hidden', 'inert', 'aria-hidden'])('ends a gesture when a parent becomes %s without a blur', async attr => {
  fire('pointerdown');
  const signal = syntaxPointer(block)!;
  host.setAttribute(attr, 'true');
  await Promise.resolve();
  expect(signal.aborted).toBe(true);
  fire('pointerdown');
  expect(syntaxPointer(block)).toBeUndefined();
  host.removeAttribute(attr);
  fire('pointerdown');
  expect(syntaxPointer(block)?.aborted).toBe(false);
});

it('does not start a secondary press or notify a discarded owner after pointer reuse', () => {
  fire('pointerdown', target, { primary: false });
  fire('pointerdown', target, { button: 2 });
  expect(syntaxPointer(block)).toBeUndefined();
  fire('pointerdown');
  const stale = vi.fn();
  syntaxPointer(block)!.addEventListener('abort', stale);
  discardSyntaxPointer(block);
  fire('pointerdown');
  const current = syntaxPointer(block)!;
  fire('pointerup');
  expect(current.aborted).toBe(true);
  expect(stale).not.toHaveBeenCalled();
});
