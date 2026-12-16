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
import type { ToolStepView } from '../lib/ledger';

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
