// @vitest-environment jsdom
// T113 FileViewer image zoom/pan/fullscreen DOM tests: accessible toolbar,
// curated zoom steps + 25–400 clamps, Fit / 1:1 pan reset, Ctrl/⌘ + wheel
// zoom around the pointer, plain-wheel + drag + arrow pan only when the image
// overflows, scope-local keyboard shortcuts, double-click Fit↔1:1, the
// fullscreen dialog (focus, Esc/backdrop/X, focus restore, Tab trap), Preview↔
// Source state preservation, in-place file switch reset, media error + Retry
// reset and T83 stale-badge/Refresh reset. Playwright QA covers the real built
// app wiring at 1440×920 and 940×640 Light.
import { act, createElement, useEffect, useRef, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import type { WorkspaceFileContent, WorkspaceMedia } from '../contract';
import { FILE_STAT_POLL_MS, UPDATED_LABEL } from '../lib/fileLiveRefresh';

vi.mock('../contract', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../contract')>();
  return { ...actual, readWorkspaceMedia: vi.fn(), workspaceFileStat: vi.fn() };
});
vi.mock('../components/MarkdownView', () => ({
  MarkdownView: ({ text }: { text: string }) => createElement('div', { 'data-md-mock': text }, text),
}));
import { readWorkspaceMedia, workspaceFileStat } from '../contract';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const MTIME = 1_700_000_000_000;
const INLINE_STAGE = { width: 1000, height: 600 };
const FULLSCREEN_STAGE = { width: 1400, height: 800 };
const NATURAL = { width: 1200, height: 800 };
// 1200×800 hero PNG placeholder bytes (jsdom never decodes the data URL).
const OLD_B64 = 'iVBORw0KGgoAAAANSUhEUg==';
const NEW_B64 = 'iVBORw0KGgoAAAANSUhEUgAA';

const onOpenInEditor = vi.fn();

let container: HTMLDivElement;
let root: Root;
let inlineStage: { width: number; height: number };

function imageFile(
  name = 'hero.png',
  overrides: Partial<WorkspaceFileContent> = {},
): WorkspaceFileContent {
  const dot = name.lastIndexOf('.');
  return {
    path: name,
    name,
    dir: '',
    extension: dot > 0 ? name.slice(dot + 1).toLowerCase() : null,
    language: null,
    size: 1536,
    mtime_ms: MTIME,
    truncated: false,
    binary: true,
    content: '',
    ...overrides,
  };
}

function imageMedia(
  base64: string = OLD_B64,
  name = 'hero.png',
  overrides: Partial<WorkspaceMedia> = {},
): WorkspaceMedia {
  return {
    path: name,
    name,
    mime: 'image/png',
    bytes: 1536,
    mtime_ms: MTIME,
    base64,
    ...overrides,
  };
}

interface HarnessProps {
  suspended?: boolean;
  initialFile: WorkspaceFileContent;
  refresh?: () => Promise<WorkspaceFileContent | null>;
  onClose?: () => void;
  retryFile?: WorkspaceFileContent;
}

/** Minimal parent mirroring App: `onRefresh` reads the disk and swaps the file. */
function Harness({ initialFile, refresh, onClose, retryFile, suspended }: HarnessProps) {
  const [file, setFile] = useState<WorkspaceFileContent | null>(initialFile);
  const [error, setError] = useState<string | null>(null);
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  // In-place file switches (App normally remounts by path): update the loaded
  // snapshot so the local reset policy can be exercised without a remount.
  useEffect(() => {
    setFile(initialFile);
    setError(null);
  }, [initialFile]);
  return createElement(FileViewer, {
    suspended,
    path: file?.path ?? initialFile.path,
    file,
    loading: false,
    error,
    editors: [{ id: 'system', label: 'System default', available: true }],
    revealLabel: 'Reveal in Finder',
    onClose: () => closeRef.current?.(),
    onRetry: () => {
      // Mirror App's retryFileViewer → loadFileViewer: the parent re-reads the
      // file, sets loading and then swaps the snapshot back in.
      if (retryFile !== undefined) {
        setFile(retryFile);
        setError(null);
      }
    },
    onRefresh: async () => {
      const next = await (refreshRef.current ? refreshRef.current() : Promise.resolve(null));
      if (next !== null) {
        setFile(next);
        setError(null);
      } else {
        setFile(null);
        setError('Could not refresh this file.');
      }
      return next;
    },
    onOpenInEditor,
    onReveal: () => undefined,
    onOpenFile: () => undefined,
  });
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let index = 0; index < 6; index += 1) await Promise.resolve();
  });
}

interface RenderOptions {
  suspended?: boolean;
  refresh?: () => Promise<WorkspaceFileContent | null>;
  onClose?: () => void;
  instanceKey?: string;
  retryFile?: WorkspaceFileContent;
}

function renderInto(initialFile: WorkspaceFileContent, options: RenderOptions = {}): void {
  act(() => {
    root.render(
      createElement(Harness, {
        key: options.instanceKey ?? initialFile.path,
        initialFile,
        suspended: options.suspended,
        refresh: options.refresh,
        onClose: options.onClose,
        retryFile: options.retryFile,
      }),
    );
  });
}

async function render(
  initialFile: WorkspaceFileContent,
  options: RenderOptions = {},
): Promise<void> {
  renderInto(initialFile, options);
  await settle();
  await settle();
}

function rerender(initialFile: WorkspaceFileContent, options: RenderOptions = {}): Promise<void> {
  return render(initialFile, { instanceKey: 'stable', ...options });
}

function q<T extends Element = HTMLElement>(selector: string, scope: ParentNode = container): T {
  const node = scope.querySelector<T>(selector);
  if (node === null) throw new Error(`Missing ${selector}`);
  return node;
}

function maybe<T extends Element = HTMLElement>(
  selector: string,
  scope: ParentNode = container,
): T | null {
  return scope.querySelector<T>(selector);
}

function fullscreen(): HTMLElement | null {
  return document.querySelector<HTMLElement>('[data-image-fullscreen]');
}

async function click(node: Element): Promise<void> {
  act(() => {
    node.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
  });
  await settle();
}

async function dblclick(node: Element): Promise<void> {
  act(() => {
    node.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true }));
  });
  await settle();
}

async function press(
  target: Element,
  key: string,
  init: KeyboardEventInit = {},
): Promise<KeyboardEvent> {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  await act(async () => {
    target.dispatchEvent(event);
    await Promise.resolve();
  });
  return event;
}

async function wheelOn(target: Element, init: WheelEventInit): Promise<WheelEvent> {
  const event = new WheelEvent('wheel', { bubbles: true, cancelable: true, ...init });
  await act(async () => {
    target.dispatchEvent(event);
    await Promise.resolve();
  });
  return event;
}

async function pointerOn(
  target: Element,
  type: string,
  init: { clientX: number; clientY: number; button?: number; pointerId?: number },
): Promise<void> {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: init.clientX,
    clientY: init.clientY,
    button: init.button ?? 0,
  });
  Object.defineProperty(event, 'pointerId', { value: init.pointerId ?? 1 });
  await act(async () => {
    target.dispatchEvent(event);
    await Promise.resolve();
  });
  await settle();
}

async function advance(ms: number): Promise<void> {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
  await settle();
}

/** Report natural dimensions on the rendered `<img>` (jsdom never decodes). */
async function loadImage(
  width: number = NATURAL.width,
  height: number = NATURAL.height,
  scope: ParentNode = container,
): Promise<void> {
  const image = q<HTMLImageElement>('img[data-image-preview]', scope);
  Object.defineProperty(image, 'naturalWidth', { configurable: true, value: width });
  Object.defineProperty(image, 'naturalHeight', { configurable: true, value: height });
  await act(async () => {
    image.dispatchEvent(new Event('load'));
    await Promise.resolve();
  });
  await settle();
}

function percent(): string {
  return q('[data-image-zoom-percent]').textContent ?? '';
}

function mode(scope: ParentNode = container): string | null {
  const rootNode = scope === container ? q('[data-image-viewer]') : q('[data-image-viewer]', scope);
  return rootNode.getAttribute('data-image-zoom-mode');
}

function pan(): string {
  return q('[data-image-stage]').getAttribute('data-image-pan') ?? '';
}

function transform(scope: ParentNode = container): string {
  return q<HTMLImageElement>('img[data-image-preview]', scope).style.transform;
}

async function zoomIn(times: number): Promise<void> {
  for (let index = 0; index < times; index += 1) await click(q('[data-image-zoom-in]'));
}

async function setupImage(options: RenderOptions = {}): Promise<void> {
  vi.mocked(readWorkspaceMedia).mockResolvedValue(imageMedia());
  await render(imageFile(), options);
  await loadImage();
}

beforeEach(() => {
  vi.mocked(readWorkspaceMedia).mockReset();
  vi.mocked(workspaceFileStat).mockReset();
  onOpenInEditor.mockReset();
  inlineStage = { ...INLINE_STAGE };
  vi.mocked(readWorkspaceMedia).mockResolvedValue(imageMedia());
  // Fit depends on the real stage box, which jsdom does not lay out. Report a
  // fixed 1000×600 inline stage and 1400×800 fullscreen stage for every
  // `.image-viewer-stage`; other elements keep jsdom's zero rect.
  const nativeRect = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
    this: HTMLElement,
  ) {
    if (this.classList?.contains('image-viewer-stage')) {
      const rect = this.closest('[data-image-fullscreen]') !== null ? FULLSCREEN_STAGE : inlineStage;
      return {
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        width: rect.width,
        height: rect.height,
        right: rect.width,
        bottom: rect.height,
        toJSON: () => ({}),
      } as DOMRect;
    }
    return nativeRect.call(this);
  });
  // jsdom reports `visible` but not focus consistently; pin the T83 poll gate open.
  Object.defineProperty(document, 'visibilityState', {
    configurable: true,
    get: () => 'visible',
  });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

describe('T113 image zoom toolbar', () => {
  it('offers PNG copy inline and fullscreen without reacting to synthetic or repeated actions', async () => {
    await setupImage();
    const copy = q<HTMLButtonElement>('[data-image-copy]');
    expect(copy.getAttribute('aria-label')).toBe('Copy image as PNG');
    expect(copy.disabled).toBe(false);
    expect((await press(copy, 'Enter', { repeat: true })).defaultPrevented).toBe(true);
    expect((await press(copy, ' ', { isComposing: true })).defaultPrevented).toBe(true);
    expect((await press(copy, 'Enter', { metaKey: true })).defaultPrevented).toBe(true);
    await click(copy);
    expect(maybe('[data-image-copy-status]')).toBeNull();
    await click(q('[data-image-fullscreen-toggle]'));
    expect(copy.isConnected).toBe(false);
    expect(q('[data-image-copy]', fullscreen()!).getAttribute('aria-label')).toBe('Copy image as PNG');
    expect(readWorkspaceMedia).toHaveBeenCalledOnce();
  });

  it('renders accessible zoom controls, Fit by default and a fitted transform', async () => {
    await setupImage();
    // 1200×800 in a 1000×600 stage (24px inset) → 0.72 → 72%.
    expect(q('[data-image-toolbar]').getAttribute('role')).toBe('toolbar');
    expect(q('[data-image-toolbar]').getAttribute('aria-label')).toBe('Image zoom controls');
    expect(q('[data-image-zoom-out]').getAttribute('aria-label')).toBe('Zoom out');
    expect(q('[data-image-zoom-in]').getAttribute('aria-label')).toBe('Zoom in');
    expect(q('[data-image-fit]').getAttribute('aria-label')).toBeNull();
    expect(q('[data-image-fit]').textContent).toBe('Fit');
    expect(q('[data-image-fit]').getAttribute('title')).toContain('0');
    expect(q('[data-image-actual]').getAttribute('aria-label')).toBeNull();
    expect(q('[data-image-actual]').textContent).toBe('1:1');
    expect(q('[data-image-actual]').getAttribute('title')).toContain('100%');
    expect(q('[data-image-fullscreen-toggle]').getAttribute('aria-label')).toBe(
      'Open image fullscreen',
    );
    expect(q('[data-image-zoom-percent]').textContent).toBe('72%');
    expect(q('[data-image-stage]').getAttribute('role')).toBe('region');
    expect(q('[data-image-stage]').getAttribute('aria-label')).toContain('Image preview of hero.png');
    expect(q('[data-image-stage]').getAttribute('aria-label')).toContain('72% (fit)');
    expect(q('[data-image-stage]').tabIndex).toBe(0);

    expect(q('[data-image-viewer]').getAttribute('data-image-zoom')).toBe('72');
    expect(mode()).toBe('fit');
    expect(q('[data-image-fit]').getAttribute('aria-pressed')).toBe('true');
    expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('false');
    expect(q<HTMLButtonElement>('[data-image-zoom-in]').disabled).toBe(false);
    expect(q<HTMLButtonElement>('[data-image-zoom-out]').disabled).toBe(false);
    expect(q('[data-image-stage]').getAttribute('data-image-pannable')).toBe('false');
    expect(q('[data-image-stage]').getAttribute('data-image-pan')).toBe('0,0');
    // CSSOM may serialize `translate(0px, 0px)` as `translate(0px)`; the
    // centred translate + fit scale are what matter.
    expect(transform()).toContain('translate(-50%, -50%)');
    expect(transform()).toMatch(/scale\(0\.72\)$/);
    expect(q<HTMLImageElement>('img[data-image-preview]').draggable).toBe(false);
    // T59 metadata caption is unchanged.
    expect(q('[data-image-meta]').textContent).toBe('1.5 KB · image/png · 1200 × 800 px');
  });

  it('zooms in/out through the curated steps and clamps at 25% and 400%', async () => {
    await setupImage();
    await click(q('[data-image-zoom-in]'));
    expect(percent()).toBe('75%');
    expect(mode()).toBe('custom');
    expect(q('[data-image-fit]').getAttribute('aria-pressed')).toBe('false');
    expect(q('[data-image-viewer]').getAttribute('data-image-zoom')).toBe('75');
    expect(transform()).toContain('scale(0.75)');

    for (const expected of [100, 125, 150, 200, 300, 400]) {
      await click(q('[data-image-zoom-in]'));
      expect(percent()).toBe(`${expected}%`);
      if (expected === 100) {
        expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('true');
      }
      if (expected === 125) {
        expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('false');
      }
    }
    expect(q<HTMLButtonElement>('[data-image-zoom-in]').disabled).toBe(true);
    expect(transform()).toContain('scale(4)');
    expect(q('[data-image-stage]').getAttribute('data-image-pannable')).toBe('true');
    // A disabled zoom-in cannot exceed 400%.
    await click(q('[data-image-zoom-in]'));
    expect(percent()).toBe('400%');

    for (const expected of [300, 200, 150, 125, 100, 75, 50, 25]) {
      await click(q('[data-image-zoom-out]'));
      expect(percent()).toBe(`${expected}%`);
    }
    expect(q<HTMLButtonElement>('[data-image-zoom-out]').disabled).toBe(true);
    expect(percent()).toBe('25%');
    expect(transform()).toContain('scale(0.25)');
    expect(q('[data-image-stage]').getAttribute('data-image-pannable')).toBe('false');
    expect(q('[data-image-fit]').getAttribute('aria-pressed')).toBe('false');
    expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('false');
    // A disabled zoom-out cannot drop below 25%.
    await click(q('[data-image-zoom-out]'));
    expect(percent()).toBe('25%');
  });

  it('resets pan on 1:1 and Fit, and Fit recomputes from the live stage size', async () => {
    await setupImage();
    await zoomIn(5); // 72 → 75 → 100 → 125 → 150 → 200
    expect(percent()).toBe('200%');
    const stage = q('[data-image-stage]');
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: 800, clientY: 500 });
    await pointerOn(stage, 'pointerup', { clientX: 800, clientY: 500 });
    expect(pan()).toBe('300,200');
    expect(transform()).toContain('translate(300px, 200px)');

    // 1:1 → natural pixels, pan reset, pannable because it overflows.
    await click(q('[data-image-actual]'));
    expect(percent()).toBe('100%');
    expect(mode()).toBe('custom');
    expect(pan()).toBe('0,0');
    expect(transform()).toContain('scale(1)');
    expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('true');
    expect(q('[data-image-stage]').getAttribute('data-image-pannable')).toBe('true');

    // Pan at 100% (bounds ±100, ±100), then Fit resets the pan.
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: 560, clientY: 340 });
    await pointerOn(stage, 'pointerup', { clientX: 560, clientY: 340 });
    expect(pan()).toBe('60,40');
    await click(q('[data-image-fit]'));
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');
    expect(pan()).toBe('0,0');
    expect(transform()).toContain('scale(0.72)');
    expect(q('[data-image-fit]').getAttribute('aria-pressed')).toBe('true');
    expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('false');
    expect(q('[data-image-stage]').getAttribute('data-image-pannable')).toBe('false');

    // A smaller stage lowers the Fit percentage on the next measure.
    inlineStage = { width: 900, height: 500 }; // 876×476 avail → 0.595 → 60%
    await act(async () => {
      window.dispatchEvent(new Event('resize'));
      await Promise.resolve();
    });
    await settle();
    expect(percent()).toBe('60%');
    expect(mode()).toBe('fit');
    expect(transform()).toContain('scale(0.595)');
    expect(q('[data-image-stage]').getAttribute('data-image-pannable')).toBe('false');
  });
});

describe('T113 wheel zoom + pan', () => {
  it('zooms around the pointer with Ctrl/⌘ + wheel and pans on plain wheel only when zoomed', async () => {
    await setupImage();
    const stage = q('[data-image-stage]');

    // Fit: a plain wheel is not consumed and does not move the image.
    const idle = await wheelOn(stage, { deltaY: 120 });
    expect(idle.defaultPrevented).toBe(false);
    expect(percent()).toBe('72%');
    expect(pan()).toBe('0,0');

    // Trackpad-style small Ctrl+wheel deltas accumulate into one step.
    const pinch1 = await wheelOn(stage, { deltaY: -10, ctrlKey: true, clientX: 800, clientY: 400 });
    const pinch2 = await wheelOn(stage, { deltaY: -10, ctrlKey: true, clientX: 800, clientY: 400 });
    expect(pinch1.defaultPrevented).toBe(true);
    expect(pinch2.defaultPrevented).toBe(true);
    expect(percent()).toBe('72%');
    const pinch3 = await wheelOn(stage, { deltaY: -25, ctrlKey: true, clientX: 800, clientY: 400 });
    expect(pinch3.defaultPrevented).toBe(true);
    expect(percent()).toBe('75%');
    // At 75% the 1200×800 image fits (900×600), so the pointer anchor clamps to 0.
    expect(pan()).toBe('0,0');

    // 75 → 100 → 125 → 150 → 200.
    await zoomIn(4);
    expect(percent()).toBe('200%');
    expect(pan()).toBe('0,0');

    // Ctrl + wheel out around the pointer (stage 1000×600; cursor offset 300,100):
    // 200% → 150%, anchor keeps the image point under the pointer fixed.
    const out = await wheelOn(stage, { deltaY: 100, ctrlKey: true, clientX: 800, clientY: 400 });
    expect(out.defaultPrevented).toBe(true);
    expect(percent()).toBe('150%');
    expect(pan()).toBe('75,25');
    expect(transform()).toContain('translate(75px, 25px)');

    // ⌘ + wheel back in at the same anchor restores the centred 200% view.
    const back = await wheelOn(stage, { deltaY: -100, metaKey: true, clientX: 800, clientY: 400 });
    expect(back.defaultPrevented).toBe(true);
    expect(percent()).toBe('200%');
    expect(pan()).toBe('0,0');

    // Plain wheel now pans (image overflows): wheel down reveals the bottom/right.
    const panned = await wheelOn(stage, { deltaY: 100, deltaX: 30 });
    expect(panned.defaultPrevented).toBe(true);
    expect(pan()).toBe('-30,-100');
    // Shift + wheel maps the vertical delta to horizontal pan.
    const shifted = await wheelOn(stage, { deltaY: 50, shiftKey: true });
    expect(shifted.defaultPrevented).toBe(true);
    expect(pan()).toBe('-80,-100');
    // Wheel pan clamps to the 200% bounds (±700, ±500).
    await wheelOn(stage, { deltaY: 100000 });
    expect(pan()).toBe('-80,-500');
    await wheelOn(stage, { deltaX: 100000, deltaY: 0 });
    expect(pan()).toBe('-700,-500');

    // Ctrl + wheel at the 400% ceiling is consumed but cannot zoom further.
    await zoomIn(2); // 200 → 300 → 400
    expect(percent()).toBe('400%');
    const ceiling = await wheelOn(stage, { deltaY: -100, ctrlKey: true, clientX: 800, clientY: 400 });
    expect(ceiling.defaultPrevented).toBe(true);
    expect(percent()).toBe('400%');
  });

  it('drags to pan only when zoomed, clamps to bounds and never starts an image drag', async () => {
    await setupImage();
    const stage = q('[data-image-stage]');
    const image = q<HTMLImageElement>('img[data-image-preview]');
    expect(image.draggable).toBe(false);

    // Fit: pointerdown still focuses the stage so shortcuts work, but no drag.
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    expect(document.activeElement).toBe(stage);
    expect(stage.getAttribute('data-image-dragging')).toBe('false');
    expect(stage.getAttribute('data-image-pannable')).toBe('false');
    await pointerOn(stage, 'pointermove', { clientX: 700, clientY: 450 });
    await pointerOn(stage, 'pointerup', { clientX: 700, clientY: 450 });
    expect(pan()).toBe('0,0');

    await zoomIn(5); // 200%
    expect(percent()).toBe('200%');
    expect(stage.getAttribute('data-image-pannable')).toBe('true');
    expect(stage.className).toContain('is-pannable');

    // Dragging moves the image with the pointer and shows the grabbing state.
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    expect(stage.getAttribute('data-image-dragging')).toBe('true');
    expect(stage.className).toContain('is-dragging');
    await pointerOn(stage, 'pointermove', { clientX: 700, clientY: 450 });
    expect(pan()).toBe('200,150');
    expect(transform()).toContain('translate(200px, 150px)');
    await pointerOn(stage, 'pointerup', { clientX: 700, clientY: 450 });
    expect(stage.getAttribute('data-image-dragging')).toBe('false');
    expect(stage.className).not.toContain('is-dragging');

    // Dragging past the edge clamps to half the overflow: ±700 × ±500.
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: 9000, clientY: 9000 });
    expect(pan()).toBe('700,500');
    expect(transform()).toContain('translate(700px, 500px)');
    await pointerOn(stage, 'pointerup', { clientX: 9000, clientY: 9000 });
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: -9000, clientY: -9000 });
    expect(pan()).toBe('-700,-500');
    await pointerOn(stage, 'pointerup', { clientX: -9000, clientY: -9000 });

    // A non-primary button never starts a drag.
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300, button: 2 });
    expect(stage.getAttribute('data-image-dragging')).toBe('false');
    await pointerOn(stage, 'pointerup', { clientX: 500, clientY: 300, button: 2 });

    // pointercancel ends the drag and leaves the pan where it was.
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: 600, clientY: 350 });
    expect(pan()).toBe('-600,-450');
    await pointerOn(stage, 'pointercancel', { clientX: 600, clientY: 350 });
    expect(stage.getAttribute('data-image-dragging')).toBe('false');
    expect(pan()).toBe('-600,-450');
  });
});

describe('T113 image keyboard shortcuts + double click', () => {
  it('handles + − 0 1 and arrows only while the image scope has focus', async () => {
    await setupImage();
    const stage = q('[data-image-stage]');
    const close = q('[aria-label="Close file viewer"]');

    // Focus is outside the image scope (viewer header / body): no zoom.
    await press(close, '+');
    expect(percent()).toBe('72%');
    const outside = await press(document.body, '+');
    expect(outside.defaultPrevented).toBe(false);
    expect(percent()).toBe('72%');

    // Focus inside the image scope: bare keys act.
    act(() => stage.focus());
    expect(document.activeElement).toBe(stage);
    let event = await press(stage, '+');
    expect(event.defaultPrevented).toBe(true);
    expect(percent()).toBe('75%');
    await press(stage, '=');
    expect(percent()).toBe('100%');
    expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('true');
    await press(stage, '-');
    expect(percent()).toBe('75%');
    await press(stage, '_');
    expect(percent()).toBe('50%');
    await press(stage, '1');
    expect(percent()).toBe('100%');
    await press(stage, '0');
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');

    // Arrows do nothing at Fit (nothing overflows) and are not consumed.
    event = await press(stage, 'ArrowRight');
    expect(event.defaultPrevented).toBe(false);
    expect(pan()).toBe('0,0');

    // 200%: arrows pan the viewport in scroll-like directions, 48px per press.
    await zoomIn(5);
    expect(percent()).toBe('200%');
    await press(stage, 'ArrowRight');
    expect(pan()).toBe('-48,0');
    await press(stage, 'ArrowLeft');
    expect(pan()).toBe('0,0');
    await press(stage, 'ArrowLeft');
    expect(pan()).toBe('48,0');
    await press(stage, 'ArrowUp');
    expect(pan()).toBe('48,48');
    await press(stage, 'ArrowDown');
    expect(pan()).toBe('48,0');
    for (let index = 0; index < 20; index += 1) await press(stage, 'ArrowRight');
    expect(pan()).toBe('-700,0');

    // Modifier chords are never stolen (interface zoom / tab switching).
    event = await press(stage, '+', { metaKey: true });
    expect(event.defaultPrevented).toBe(false);
    expect(percent()).toBe('200%');
    event = await press(stage, '1', { ctrlKey: true });
    expect(event.defaultPrevented).toBe(false);
    expect(mode()).toBe('custom');
    expect(percent()).toBe('200%');
    event = await press(stage, 'ArrowLeft', { altKey: true });
    expect(event.defaultPrevented).toBe(false);
    expect(pan()).toBe('-700,0');

    // Header focus again: the handler is scope-local, not global.
    await press(close, '0');
    expect(percent()).toBe('200%');

    // Clicking the stage focuses it so shortcuts work immediately after.
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointerup', { clientX: 500, clientY: 300 });
    expect(document.activeElement).toBe(stage);
    await press(stage, '0');
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');
  });

  it('double-click toggles between Fit and 1:1', async () => {
    await setupImage();
    const stage = q('[data-image-stage]');
    await dblclick(stage);
    expect(percent()).toBe('100%');
    expect(mode()).toBe('custom');
    expect(q('[data-image-actual]').getAttribute('aria-pressed')).toBe('true');
    await dblclick(stage);
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');
    expect(q('[data-image-fit]').getAttribute('aria-pressed')).toBe('true');

    // From another custom step (125%), double-click also returns to Fit.
    await click(q('[data-image-actual]'));
    await click(q('[data-image-zoom-in]'));
    expect(percent()).toBe('125%');
    await dblclick(stage);
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');
  });
});

describe('T113 image fullscreen', () => {
  it('yields to a blocking prompt on the same render and never reopens or rereads on resume', async () => {
    const file = imageFile();
    vi.mocked(readWorkspaceMedia).mockResolvedValue(imageMedia());
    await render(file);
    await loadImage();
    await click(q('[data-image-actual]'));
    await click(q('[data-image-fullscreen-toggle]'));
    expect(fullscreen()).not.toBeNull();
    const prompt = document.createElement('button');
    document.body.append(prompt);
    try {
      prompt.focus();
      renderInto(file, { suspended: true });
      expect(fullscreen()).toBeNull();
      expect(document.activeElement).toBe(prompt);
      expect(q('.file-viewer-layer').hasAttribute('inert')).toBe(true);
      await click(q('[data-image-fullscreen-toggle]'));
      expect(fullscreen()).toBeNull();
      await render(file);
      expect(fullscreen()).toBeNull();
      expect(document.activeElement).toBe(prompt);
      expect(percent()).toBe('100%');
      expect(readWorkspaceMedia).toHaveBeenCalledOnce();
    } finally {
      prompt.remove();
    }
  });

  it('does not restore focus to the viewer while the window is inactive or the owner is inert', async () => {
    const file = imageFile();
    vi.mocked(readWorkspaceMedia).mockResolvedValue(imageMedia());
    await render(file);
    await click(q('[data-image-fullscreen-toggle]'));
    await render(file, { suspended: true });
    expect(fullscreen()).toBeNull();
    expect(document.activeElement).toBe(document.body);
    await render(file);
    await click(q('[data-image-fullscreen-toggle]'));
    vi.mocked(document.hasFocus).mockReturnValue(false);
    await click(q('[data-image-fullscreen-close]', document.body));
    expect(fullscreen()).toBeNull();
    expect(document.activeElement).toBe(document.body);
  });

  it('opens a fullscreen dialog with shared zoom, closes via Esc/backdrop/X and restores focus', async () => {
    const onClose = vi.fn();
    await setupImage({ onClose });
    const toggle = q('[data-image-fullscreen-toggle]');
    expect(toggle.getAttribute('aria-label')).toBe('Open image fullscreen');
    await click(toggle);

    const dialog = fullscreen();
    expect(dialog).not.toBeNull();
    expect(dialog!.getAttribute('role')).toBe('dialog');
    expect(dialog!.getAttribute('aria-modal')).toBe('true');
    expect(dialog!.getAttribute('aria-label')).toBe('Image fullscreen: hero.png');
    // The inline viewer is replaced while the overlay is up (one set of controls).
    expect(maybe('[data-image-viewer]')).toBeNull();
    const closeBtn = q<HTMLButtonElement>('[data-image-fullscreen-close]', dialog!);
    expect(closeBtn.getAttribute('aria-label')).toBe('Close fullscreen image');
    expect(document.activeElement).toBe(closeBtn);
    // Fullscreen has its own (larger) stage: 1400×800 → 1376×776 avail → 0.97.
    expect(q('[data-image-zoom-percent]', dialog!).textContent).toBe('97%');
    expect(transform(document)).toContain('scale(0.97)');
    expect(q('[data-image-meta]').textContent).toContain('1200 × 800 px');

    // Shortcuts work while focus is in the overlay; zoom is shared with inline.
    await press(closeBtn, '+'); // fit 97 → 100
    expect(q('[data-image-zoom-percent]', dialog!).textContent).toBe('100%');
    await click(q('[data-image-zoom-in]', dialog!));
    expect(q('[data-image-zoom-percent]', dialog!).textContent).toBe('125%');
    expect(transform(document)).toContain('scale(1.25)');

    // Escape closes only the overlay; the viewer stays open and focus returns.
    const closeEscape = new KeyboardEvent('keydown', {
      key: 'Escape',
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      closeBtn.dispatchEvent(closeEscape);
      await Promise.resolve();
    });
    await settle();
    expect(fullscreen()).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    expect(q('[data-image-viewer]')).toBeTruthy();
    expect(percent()).toBe('125%');
    expect(document.activeElement).toBe(q('[data-image-fullscreen-toggle]'));

    // Backdrop click closes; clicking inside the dialog does not.
    await click(q('[data-image-fullscreen-toggle]'));
    const backdrop = q('[data-image-fullscreen-backdrop]', document.body);
    await click(q('.image-fullscreen-name', fullscreen()!));
    expect(fullscreen()).not.toBeNull();
    await click(backdrop);
    expect(fullscreen()).toBeNull();
    expect(document.activeElement).toBe(q('[data-image-fullscreen-toggle]'));

    // X button closes.
    await click(q('[data-image-fullscreen-toggle]'));
    await click(q('[data-image-fullscreen-close]', fullscreen()!));
    expect(fullscreen()).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(q('[data-image-fullscreen-toggle]'));

    // Esc twice: first closes fullscreen, second closes the FileViewer.
    await click(q('[data-image-fullscreen-toggle]'));
    const focused = document.activeElement!;
    await press(focused, 'Escape');
    await settle();
    expect(fullscreen()).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    const inlineToggle = q('[data-image-fullscreen-toggle]');
    expect(document.activeElement).toBe(inlineToggle);
    await press(inlineToggle, 'Escape');
    await settle();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('traps Tab inside the fullscreen dialog instead of the viewer behind it', async () => {
    const descriptor = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetParent');
    // jsdom has no layout: every offsetParent is null, so make the viewer's
    // existing focusable filter see the real controls (real browsers do).
    Object.defineProperty(HTMLElement.prototype, 'offsetParent', {
      configurable: true,
      get() {
        return document.body;
      },
    });
    try {
      await setupImage();
      await click(q('[data-image-fullscreen-toggle]'));
      const dialog = fullscreen()!;
      const stage = q('[data-image-stage]', dialog);
      const first = q('[data-image-zoom-out]', dialog);
      act(() => stage.focus());
      // Tab from the last focusable (the stage) wraps to the first toolbar button.
      const forward = await press(stage, 'Tab');
      expect(forward.defaultPrevented).toBe(true);
      expect(document.activeElement).toBe(first);
      // Shift+Tab from the first wraps back to the stage (last).
      act(() => first.focus());
      const backward = await press(first, 'Tab', { shiftKey: true });
      expect(backward.defaultPrevented).toBe(true);
      expect(document.activeElement).toBe(stage);
      // Focus that escaped the dialog is pulled back in on the next Tab.
      act(() => q('[aria-label="Close file viewer"]').focus());
      await press(document.activeElement!, 'Tab');
      expect(dialog.contains(document.activeElement)).toBe(true);
    } finally {
      if (descriptor) Object.defineProperty(HTMLElement.prototype, 'offsetParent', descriptor);
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>).offsetParent;
    }
  });
});

describe('T113 reset policy + T83/T105 live refresh', () => {
  it('keeps zoom/pan across Preview ↔ Source and resets to Fit when the file switches in place', async () => {
    await setupImage();
    await zoomIn(5);
    expect(percent()).toBe('200%');
    const stage = q('[data-image-stage]');
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: 600, clientY: 350 });
    await pointerOn(stage, 'pointerup', { clientX: 600, clientY: 350 });
    expect(pan()).toBe('100,50');

    // Source: unchanged binary hint, no image controls, no media read needed.
    await click(q('[data-file-view-mode="source"]'));
    expect(maybe('[data-image-viewer]')).toBeNull();
    expect(q('[data-file-binary]').textContent).toContain('Switch to Preview for an image preview');
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);

    // Back to Preview: the state lives in FileViewer, so 200% + pan survive.
    await click(q('[data-file-view-mode="preview"]'));
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    expect(percent()).toBe('200%');
    await loadImage();
    expect(percent()).toBe('200%');
    expect(mode()).toBe('custom');
    expect(pan()).toBe('100,50');
    expect(transform()).toContain('translate(100px, 50px)');

    // Switch the open file in place: Fit at the new natural size, pan cleared.
    const nextFile = imageFile('other.png', { size: 900 });
    vi.mocked(readWorkspaceMedia).mockResolvedValue(
      imageMedia('iVBORw0KGgo=', 'other.png', { bytes: 900 }),
    );
    await rerender(nextFile);
    await settle();
    await loadImage(600, 400);
    expect(q('[data-image-viewer]').getAttribute('data-image-zoom-mode')).toBe('fit');
    expect(percent()).toBe('100%');
    expect(pan()).toBe('0,0');
    expect(transform()).toContain('scale(1)');
    expect(q('[data-image-meta]').textContent).toContain('600 × 400 px');
    expect(q('[data-image-fit]').getAttribute('aria-pressed')).toBe('true');
  });

  it('keeps zoom while T83 marks the image stale, then Refresh reloads it at Fit', async () => {
    vi.useFakeTimers();
    const disk = { size: 1536, mtime_ms: MTIME, base64: OLD_B64 };
    vi.mocked(readWorkspaceMedia).mockImplementation(async (path: string) =>
      imageMedia(disk.base64, 'hero.png', {
        path,
        bytes: disk.size,
        mtime_ms: disk.mtime_ms,
      }),
    );
    vi.mocked(workspaceFileStat).mockImplementation(async (path: string) => ({
      path,
      exists: true,
      size: disk.size,
      mtime_ms: disk.mtime_ms,
    }));
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return imageFile('hero.png', { size: disk.size, mtime_ms: disk.mtime_ms });
    };
    await render(imageFile('hero.png', { size: disk.size, mtime_ms: disk.mtime_ms }), { refresh });
    await loadImage();
    const firstImage = q<HTMLImageElement>('img[data-image-preview]');
    expect(firstImage.getAttribute('src')).toBe(`data:image/png;base64,${OLD_B64}`);

    await zoomIn(5); // 200%
    const stage = q('[data-image-stage]');
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: 600, clientY: 350 });
    await pointerOn(stage, 'pointerup', { clientX: 600, clientY: 350 });
    expect(percent()).toBe('200%');
    expect(pan()).toBe('100,50');

    // Disk changes: the poll only marks the media stale — no refresh, no
    // media re-read, same <img>, same zoom/pan (T83/T105 policy intact).
    disk.size = 2048;
    disk.mtime_ms = MTIME + 5000;
    disk.base64 = NEW_B64;
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(0);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);
    expect(q('[data-file-stale="changed"]').textContent).toContain('File changed — Refresh');
    expect(q('img[data-image-preview]')).toBe(firstImage);
    expect(firstImage.getAttribute('src')).toBe(`data:image/png;base64,${OLD_B64}`);
    expect(percent()).toBe('200%');
    expect(pan()).toBe('100,50');
    await advance(FILE_STAT_POLL_MS);
    expect(refreshCalls).toBe(0);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(1);

    // Clicking the stale badge re-reads file + payload; the new image starts
    // at Fit (pan cleared) and the badge clears to Updated just now.
    await click(q('[data-file-stale="changed"]'));
    expect(refreshCalls).toBe(1);
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(2);
    const reloaded = q<HTMLImageElement>('img[data-image-preview]');
    expect(reloaded).not.toBe(firstImage);
    expect(reloaded.getAttribute('src')).toBe(`data:image/png;base64,${NEW_B64}`);
    expect(mode()).toBe('fit');
    expect(pan()).toBe('0,0');
    expect(percent()).toBe('100%'); // until the reloaded image reports its size
    expect(maybe('[data-file-stale]')).toBeNull();
    expect(q('[data-file-updated]').textContent).toContain(UPDATED_LABEL);
    await loadImage();
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');
    expect(pan()).toBe('0,0');
    expect(transform()).toContain('scale(0.72)');
  });

  it('resets to Fit after a media error and Retry, and keeps the T59 error/Retry states', async () => {
    vi.mocked(readWorkspaceMedia)
      .mockResolvedValueOnce(imageMedia(OLD_B64))
      .mockRejectedValueOnce(new Error('Could not read media file.'))
      .mockResolvedValueOnce(imageMedia(NEW_B64));
    const refresh = async () =>
      imageFile('hero.png', { size: 2048, mtime_ms: MTIME + 5000 });
    await render(imageFile('hero.png'), { refresh });
    await loadImage();
    await zoomIn(5);
    expect(percent()).toBe('200%');

    // A manual Refresh fails while re-reading the image payload.
    await click(q('[data-refresh-file]'));
    await settle();
    expect(q('[data-image-error]').textContent).toContain('Could not preview this image');
    expect(q('[data-image-error]').textContent).toContain('Could not read media file.');
    // Retry refetches; the recovered image is back at Fit, not the old 200%.
    await click(q('[data-image-error] button'));
    expect(readWorkspaceMedia).toHaveBeenCalledTimes(3);
    await settle();
    expect(q('img[data-image-preview]').getAttribute('src')).toBe(
      `data:image/png;base64,${NEW_B64}`,
    );
    expect(mode()).toBe('fit');
    expect(pan()).toBe('0,0');
    await loadImage();
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');
    expect(pan()).toBe('0,0');
  });

  it('resets to Fit after a file-level refresh error and Retry', async () => {
    vi.mocked(readWorkspaceMedia).mockResolvedValue(imageMedia());
    let refreshCalls = 0;
    const refresh = async () => {
      refreshCalls += 1;
      return null;
    };
    await render(imageFile(), { refresh, retryFile: imageFile() });
    await loadImage();
    await zoomIn(5);
    expect(percent()).toBe('200%');
    const stage = q('[data-image-stage]');
    await pointerOn(stage, 'pointerdown', { clientX: 500, clientY: 300 });
    await pointerOn(stage, 'pointermove', { clientX: 600, clientY: 350 });
    await pointerOn(stage, 'pointerup', { clientX: 600, clientY: 350 });
    expect(pan()).toBe('100,50');

    // The parent's file read fails → the viewer shows its normal error state.
    await click(q('[data-refresh-file]'));
    await settle();
    expect(refreshCalls).toBe(1);
    expect(container.textContent).toContain('Could not refresh this file.');
    expect(maybe('[data-image-viewer]')).toBeNull();

    // Retry re-reads the file; the recovered image starts at Fit, not 200%.
    await click(q('.file-viewer-message.is-error button'));
    await settle();
    await loadImage();
    expect(percent()).toBe('72%');
    expect(mode()).toBe('fit');
    expect(pan()).toBe('0,0');
    expect(transform()).toContain('scale(0.72)');
  });
});
