// @vitest-environment jsdom
// T75 — DOM tests for tool-result images: transcript ToolTimeline thumbnails
// (auto-expanded image run, safe data URL, alt text, lightbox open/Esc/focus
// return), Inspector output images, the shared lightbox and the fallback for a
// non-allowlisted media type (never rendered as an image URL).
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { ToolResultImage } from '../contract';
import { Inspector } from '../components/Inspector';
import { ToolTimeline } from '../components/ToolTimeline';
import { ToolResultImageGrid } from '../components/ToolResultImages';
import { createTurn, type ToolStepView } from '../lib/ledger';
import { ChatImageContext, type ChatImageScope } from '../lib/chatImage';
import { MESSAGE_ID, MESSAGE_ID_2, SESSION_ID } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PNG =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';
const SHOT: ToolResultImage = {
  media_type: 'image/png',
  data: PNG,
  name: 'browser-screenshot.png',
};
const SHOT_OUTPUT =
  'Screenshot of Fixture (http://127.0.0.1:4180/fixture.html) — 800×600 px, attached as tool-result image.';

function tool(overrides: Partial<ToolStepView> = {}): ToolStepView {
  return {
    callId: 'call-shot',
    messageId: 'assistant-1',
    name: 'browser_screenshot',
    arguments: {},
    argumentsText: '{}',
    status: 'completed',
    progress: '',
    output: SHOT_OUTPUT,
    isError: false,
    truncated: false,
    images: [SHOT],
    diff: null,
    durationMs: 42,
    startedAt: 0,
    finishedAt: 42,
    seq: 0,
    ...overrides,
  };
}

let container: HTMLDivElement;
let root: Root | null = null;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
});

afterEach(() => {
  if (root) {
    act(() => {
      root?.unmount();
    });
    root = null;
  }
  container.remove();
  document.body.innerHTML = '';
});

function render(element: ReturnType<typeof createElement>): void {
  root = createRoot(container);
  act(() => {
    root?.render(element);
  });
}

describe('ToolTimeline tool-result images', () => {
  it('auto-expands the image run and renders a safe thumbnail that opens the lightbox', () => {
    render(
      createElement(ToolTimeline, {
        tools: [tool()],
        selectedCallId: null,
        onSelectTool: () => undefined,
      }),
    );

    // The image run is revealed without clicking the group toggle.
    expect(container.querySelector('.tool-timeline.is-open')).not.toBeNull();
    const grid = container.querySelector('[data-testid="tool-card-image"]');
    expect(grid).not.toBeNull();
    expect(grid?.getAttribute('aria-label')).toContain('browser_screenshot');
    const thumb = container.querySelector(
      '[data-testid="tool-card-image-thumb"]',
    ) as HTMLButtonElement | null;
    expect(thumb).not.toBeNull();
    expect(thumb?.getAttribute('aria-label')).toBe(
      'Preview image: Tool result image: browser-screenshot.png',
    );
    const img = thumb?.querySelector('img');
    expect(img?.getAttribute('src')).toBe(`data:image/png;base64,${PNG}`);
    expect(img?.getAttribute('alt')).toBe('Tool result image: browser-screenshot.png');
    expect(container.textContent).toContain('Image');

    // The output preview toggle still reveals the bounded text next to images.
    act(() => {
      container.querySelector<HTMLButtonElement>('.tool-expand')?.click();
    });
    expect(container.textContent).toContain('Screenshot of Fixture');

    // Click opens the shared lightbox portal with the same safe data URL.
    const thumbAfter = container.querySelector(
      '[data-testid="tool-card-image-thumb"]',
    ) as HTMLButtonElement;
    act(() => {
      thumbAfter.click();
    });
    const lightbox = document.querySelector('[data-testid="image-lightbox"]');
    expect(lightbox).not.toBeNull();
    expect(lightbox?.getAttribute('aria-modal')).toBe('true');
    expect(lightbox?.querySelector('img')?.getAttribute('src')).toBe(
      `data:image/png;base64,${PNG}`,
    );
    expect(document.body.textContent).toContain('Tool result image: browser-screenshot.png');

    // Esc closes it and returns focus to the thumbnail that opened it.
    act(() => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(document.querySelector('[data-testid="image-lightbox"]')).toBeNull();
    expect(document.activeElement).toBe(thumbAfter);
  });

  it('renders up to the host-capped images in order and no image DOM for text-only tools', () => {
    const images: ToolResultImage[] = [
      { media_type: 'image/png', data: PNG, name: 'one.png' },
      { media_type: 'image/jpeg', data: '/9j/4AAQ', name: 'two.jpg' },
    ];
    render(
      createElement(ToolTimeline, {
        tools: [
          tool({ callId: 'call-img', images, seq: 0 }),
          tool({
            callId: 'call-text',
            name: 'read',
            output: 'file body',
            images: [],
            seq: 1,
          }),
        ],
        selectedCallId: null,
        onSelectTool: () => undefined,
      }),
    );
    const thumbs = container.querySelectorAll('[data-testid="tool-card-image-thumb"]');
    expect(thumbs).toHaveLength(2);
    expect(thumbs[0].querySelector('img')?.getAttribute('alt')).toBe(
      'Tool result image: one.png',
    );
    expect(thumbs[1].querySelector('img')?.getAttribute('src')).toBe(
      'data:image/jpeg;base64,/9j/4AAQ',
    );
    // The text-only row has no image badge.
    const rows = container.querySelectorAll('.tool-step');
    expect(rows).toHaveLength(2);
    expect(rows[1].querySelector('[data-testid="tool-card-image"]')).toBeNull();
    expect(rows[1].textContent).not.toContain('Image');
  });

  it('falls back safely for an unexpected media type and never emits an image URL', () => {
    render(
      createElement(ToolTimeline, {
        tools: [
          tool({
            images: [{ media_type: 'image/svg+xml', data: '<svg onload=alert(1)>', name: 'x.svg' }],
          }),
        ],
        selectedCallId: null,
        onSelectTool: () => undefined,
      }),
    );
    expect(container.querySelector('[data-testid="tool-card-image-thumb"]')).toBeNull();
    const fallback = container.querySelector('[data-testid="tool-card-image-fallback"]');
    expect(fallback).not.toBeNull();
    expect(fallback?.getAttribute('role')).toBe('img');
    expect(fallback?.getAttribute('aria-label')).toContain('preview unavailable');
    expect(container.innerHTML).not.toContain('image/svg+xml');
    expect(container.innerHTML).not.toContain('data:image');
  });
});

describe('Inspector tool-result images', () => {
  it('retires the gallery when the Inspector switches tools, even with matching names and image prefixes', () => {
    function inspect(callId: string, data: string) {
      return createElement(Inspector, {
        open: true, tool: tool({ callId, images: [{ ...SHOT, data }] }),
        todos: [], warnings: [], diagnostics: {},
      });
    }
    render(inspect('first', PNG));
    const open = () => act(() => {
      container.querySelector<HTMLButtonElement>('[data-testid="inspector-tool-image-thumb"]')!.click();
    });
    open();
    expect(document.querySelector('.image-lightbox img')?.getAttribute('src')).toContain(PNG);
    const next = PNG.slice(0, 16) + 'BBBB';
    act(() => root!.render(inspect('second', next)));
    expect(document.querySelector('.image-lightbox')).toBeNull();
    expect(document.body.innerHTML).not.toContain(PNG);
    open();
    expect(document.querySelector('.image-lightbox img')?.getAttribute('src')).toContain(next);
    act(() => root!.render(inspect('third', next)));
    expect(document.querySelector('.image-lightbox')).toBeNull();
  });

  it('shows the image thumbnails in the output tab and opens the lightbox', () => {
    render(
      createElement(Inspector, {
        open: true,
        tool: tool(),
        todos: [],
        warnings: [],
        diagnostics: {},
      }),
    );
    expect(container.querySelector('[data-testid="inspector-tool-images"]')).not.toBeNull();
    const thumb = container.querySelector(
      '[data-testid="inspector-tool-image-thumb"]',
    ) as HTMLButtonElement | null;
    expect(thumb).not.toBeNull();
    expect(thumb?.querySelector('img')?.getAttribute('src')).toBe(
      `data:image/png;base64,${PNG}`,
    );
    // The textual output stays alongside the image.
    expect(container.querySelector('.inspector-code')?.textContent).toBe(SHOT_OUTPUT);

    act(() => {
      thumb?.click();
    });
    expect(document.querySelector('[data-testid="image-lightbox"]')).not.toBeNull();
    act(() => {
      document.querySelector<HTMLButtonElement>('.image-lightbox-close')?.click();
    });
    expect(document.querySelector('[data-testid="image-lightbox"]')).toBeNull();
    expect(document.activeElement).toBe(thumb);
  });

  it('still shows an image when the textual output is empty and falls back for a stale image-only result', () => {
    render(
      createElement(Inspector, {
        open: true,
        tool: tool({ output: '', images: [SHOT] }),
        todos: [],
        warnings: [],
        diagnostics: {},
      }),
    );
    expect(container.querySelector('[data-testid="inspector-tool-images"]')).not.toBeNull();
    expect(container.textContent).not.toContain('No output recorded');

    act(() => {
      root?.unmount();
    });
    root = null;
    render(
      createElement(Inspector, {
        open: true,
        tool: tool({ output: '', images: [SHOT] }),
        todos: [],
        warnings: [],
        diagnostics: {},
      }),
    );
    // Text-only tool with no output keeps the empty state.
    act(() => {
      root?.unmount();
    });
    root = null;
    render(
      createElement(Inspector, {
        open: true,
        tool: tool({ name: 'read', output: '', images: [] }),
        todos: [],
        warnings: [],
        diagnostics: {},
      }),
    );
    expect(container.querySelector('[data-testid="inspector-tool-images"]')).toBeNull();
    expect(container.textContent).toContain('No output recorded for this step.');
  });
});

describe('Scoped image gallery', () => {
  const dialog = () => document.querySelector('.image-lightbox');
  const inside = (selector: string) => dialog()!.querySelector<HTMLElement>(selector)!;
  const image = () => inside('img') as HTMLImageElement;
  const count = () => inside('.image-lightbox-count').textContent;
  const buttons = () => container.querySelectorAll<HTMLButtonElement>('.tool-result-images button');
  const open = (index: number) => act(() => buttons()[index].click());
  const key = (key: string, options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options });
    act(() => { document.activeElement!.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const grid = () => createElement(ToolResultImageGrid, { images: [
    SHOT, { ...SHOT, name: 'copy.png' }, { ...SHOT, name: 'last.webp', data: 'AAAA', media_type: 'image/webp' },
  ] });

  it('bounds navigation, traps focus, ignores modified and composing arrows, and restores the opening thumbnail', () => {
    render(grid());
    open(1);
    const close = '.image-lightbox-close';
    expect(document.activeElement).toBe(inside(close));
    expect(count()).toBe('2 of 3');
    expect(key('Tab', { shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(inside('[data-gallery-next]'));
    for (let i = 0; i < 12; i++) {
      expect(key('Tab')).toBe(true);
      expect(dialog()?.contains(document.activeElement)).toBe(true);
    }
    for (const flags of [{ shiftKey: true }, { metaKey: true }, { altKey: true }, { ctrlKey: true }, { isComposing: true }]) {
      expect(key('ArrowLeft', flags)).toBe(false);
      expect(count()).toBe('2 of 3');
    }
    expect(key('ArrowRight')).toBe(true);
    expect(count()).toBe('3 of 3');
    expect(image().src).toBe('data:image/webp;base64,AAAA');
    expect(inside('[data-gallery-next]').hasAttribute('disabled')).toBe(true);
    expect(key('ArrowRight')).toBe(true);
    expect(count()).toBe('3 of 3');
    for (let i = 0; i < 3; i++) expect(key('ArrowLeft')).toBe(true);
    expect(count()).toBe('1 of 3');
    expect(inside('[data-gallery-previous]').hasAttribute('disabled')).toBe(true);
    expect(key('Escape')).toBe(true);
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(buttons()[1]);
    expect(key('ArrowRight')).toBe(false);
  });

  it('uses only visible, enabled and mounted thumbnails and closes on invalidation', () => {
    render(grid());
    buttons()[1].hidden = true;
    buttons()[2].setAttribute('aria-hidden', 'true');
    open(2);
    expect(dialog()).toBeNull();
    open(0);
    expect(dialog()?.querySelector('[data-gallery-next]')).toBeNull();
    act(() => { document.querySelector<HTMLElement>('.image-lightbox-backdrop')!.click(); });
    expect(document.activeElement).toBe(buttons()[0]);
    buttons()[1].hidden = false;
    buttons()[2].removeAttribute('aria-hidden');
    open(0);
    expect(count()).toBe('1 of 3');
    buttons()[1].disabled = true;
    key('ArrowRight');
    expect(dialog()).toBeNull();
    open(0);
    expect(count()).toBe('1 of 2');
    act(() => { buttons()[2].querySelector('img')!.dispatchEvent(new Event('error')); });
    expect(dialog()).toBeNull();
  });

  it('yields to incoming permission dialogs and an inert owner without moving focus behind either', async () => {
    render(grid());
    open(0);
    const prompt = document.createElement('div');
    prompt.setAttribute('aria-modal', 'true');
    const confirm = document.createElement('button');
    prompt.append(confirm);
    document.body.append(prompt);
    act(() => confirm.focus());
    expect(dialog()).toBeNull();
    expect(document.activeElement).toBe(confirm);
    prompt.remove();
    open(1);
    expect(dialog()).not.toBeNull();
    await act(async () => { container.setAttribute('inert', ''); });
    expect(dialog()).toBeNull();
    expect(document.activeElement).not.toBe(buttons()[1]);
    open(0);
    expect(dialog()).toBeNull();
    await act(async () => { container.removeAttribute('inert'); });
    expect(dialog()).toBeNull();
  });

  it('requires the main chat scope to save a persisted tool image, including during a running turn', () => {
    const turn = createTurn('streaming', null, 1);
    const step = tool({ messageId: MESSAGE_ID, resultId: MESSAGE_ID_2 });
    turn.tools = [step];
    const scope: ChatImageScope = {
      sessionId: SESSION_ID, expectedWorkspace: '/work/demo', turns: [turn],
      current() { throw new Error('A synthetic click cannot authorize saving'); },
    };
    const tile = createElement(ToolResultImageGrid, { images: step.images });
    render(createElement(ChatImageContext.Provider, { value: scope }, tile));
    open(0);
    const save = inside('[data-image-save]') as HTMLButtonElement;
    expect(save.getAttribute('aria-label')).toBe('Save image as…');
    expect(save.disabled).toBe(true);
    Object.defineProperties(image(), { naturalWidth: { value: 10 }, naturalHeight: { value: 10 } });
    act(() => { image().dispatchEvent(new Event('load')); });
    expect(save.disabled).toBe(false);
    act(() => save.focus());
    expect(key('Enter', { repeat: true })).toBe(true);
    expect(key(' ', { isComposing: true })).toBe(true);
    act(() => save.click());
    expect(dialog()?.querySelector('[data-image-copy-status]')).toBeNull();
    act(() => root!.render(createElement(ChatImageContext.Provider, { value: null }, tile)));
    expect(save.isConnected).toBe(false);
    expect(inside('[data-image-copy]')).not.toBeNull();
  });

  it('offers copy only for decoded local raster previews and revalidates on navigation', () => {
    render(grid());
    open(0);
    const copy = inside('[data-image-copy]') as HTMLButtonElement;
    expect(dialog()?.querySelector('[data-image-save]')).toBeNull();
    expect(copy.disabled).toBe(true);
    Object.defineProperties(image(), { naturalWidth: { value: 10 }, naturalHeight: { value: 10 } });
    act(() => { image().dispatchEvent(new Event('load')); });
    expect(copy.disabled).toBe(false);
    act(() => copy.click());
    expect(dialog()?.querySelector('[data-image-copy-status]')).toBeNull();
    act(() => inside('[data-gallery-next]').click());
    expect(copy.isConnected).toBe(false);
    expect((inside('[data-image-copy]') as HTMLButtonElement).disabled).toBe(true);
    act(() => inside('[data-gallery-next]').click());
    expect(dialog()?.querySelector('[data-image-copy]')).toBeNull();
  });

  it('pans a zoomed image instead of switching and resets fit on every transition, even for repeated pixels', () => {
    render(grid());
    open(0);
    const first = image();
    expect(first.style.visibility).toBe('hidden');
    const stage = inside('[data-image-stage]');
    Object.defineProperties(stage, { clientWidth: { value: 400 }, clientHeight: { value: 300 } });
    Object.defineProperties(first, { naturalWidth: { value: 1200 }, naturalHeight: { value: 600 } });
    act(() => {
      window.dispatchEvent(new Event('resize'));
      first.dispatchEvent(new Event('load'));
    });
    expect(first.style.visibility).not.toBe('hidden');
    expect(stage.dataset.imagePannable).toBe('false');
    const actual = inside('[data-image-actual]');
    const down = new MouseEvent('mousedown', { button: 0, bubbles: true, cancelable: true });
    act(() => { actual.dispatchEvent(down); });
    expect(down.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(stage);
    expect(key('1')).toBe(true);
    expect(stage.dataset.imagePannable).toBe('true');
    expect(key('ArrowRight')).toBe(true);
    expect(stage.dataset.imagePan).not.toBe('0,0');
    expect(count()).toBe('1 of 3');
    act(() => inside('[data-gallery-next]').click());
    expect(count()).toBe('2 of 3');
    expect(image().src).toBe(first.src);
    expect(image()).not.toBe(first);
    expect(inside('[data-image-stage]').dataset.imagePan).toBe('0,0');
    expect(inside('[data-image-viewer]').dataset.imageZoomMode).toBe('fit');
    act(() => { first.dispatchEvent(new Event('error')); });
    expect(image().alt).toContain('copy.png');
    act(() => { image().dispatchEvent(new Event('error')); });
    expect(dialog()?.textContent).toContain('Image preview unavailable');
    expect(key('ArrowRight')).toBe(true);
    expect(image().alt).toContain('last.webp');
  });
});
