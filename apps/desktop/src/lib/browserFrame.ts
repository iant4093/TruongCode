import { watchVisibility, windowVisible } from './visibility';
import {
  BROWSER_DOM_OVERLAY_SELECTOR,
  computeBrowserFrame,
  framesEqual,
  hiddenBrowserFrame,
  type BrowserFrame,
} from './browser';

// One native frame per workbench, including across unmounts. Keep one IPC in
// flight and the latest geometry. A hide must get through before a later show.
export class BrowserFrameQueue {
  private desired: BrowserFrame | null = null;
  private hide: BrowserFrame | null = null;
  private sending = false;
  private timer: number | undefined;
  private failures = 0;
  private owner: { error: (reason: unknown) => void } | null = null;

  constructor(private readonly send: (frame: BrowserFrame) => Promise<unknown>) {}

  bind(error: (reason: unknown) => void) {
    const owner = { error };
    this.owner = owner;
    return {
      place: (frame: BrowserFrame | null) => {
        if (this.owner === owner) this.request(frame);
      },
      retry: () => {
        if (this.owner === owner && this.failures >= 3) {
          this.failures = 0;
          void this.flush();
        }
      },
      release: () => {
        if (this.owner !== owner) return;
        this.owner = null;
        this.request(null);
      },
    };
  }

  private request(visible: BrowserFrame | null) {
    const frame = visible ?? hiddenBrowserFrame(this.desired);
    if (framesEqual(frame, this.desired)) return;
    window.clearTimeout(this.timer);
    this.desired = frame;
    if (!frame.visible) this.hide = frame;
    this.failures = 0;
    void this.flush();
  }

  private async flush() {
    if (this.sending || !this.desired) return;
    const frame = this.hide ?? this.desired;
    this.hide = null;
    this.sending = true;
    try {
      await this.send(frame);
    } catch (reason) {
      // Stale rejections cannot retry an old show over a new menu, reset
      // geometry or report errors to a replacement panel.
      if (frame === this.desired) {
        this.failures++;
        if (this.failures < 3) {
          this.timer = window.setTimeout(() => void this.flush(), this.failures === 1 ? 60 : 240);
        } else {
          this.owner?.error(reason);
        }
      }
    } finally {
      this.sending = false;
      if (frame !== this.desired) void this.flush();
    }
  }
}

type FrameOwner = Pick<ReturnType<BrowserFrameQueue['bind']>, 'place' | 'retry'>;

function addedOverlay(record: MutationRecord): Element | null {
  if (record.type === 'attributes') {
    const node = record.target;
    if (!(node instanceof Element) || !node.isConnected || record.attributeName !== 'class') return null;
    if (node.matches(BROWSER_DOM_OVERLAY_SELECTOR)) return node;
    return node.classList.contains('toast-stack') ? node.querySelector('.toast') : null;
  }
  for (const node of record.addedNodes) {
    if (!(node instanceof Element) || !node.isConnected) continue;
    if (node.matches(BROWSER_DOM_OVERLAY_SELECTOR)) return node;
    const child = node.childElementCount && node.querySelector(BROWSER_DOM_OVERLAY_SELECTOR);
    if (child) return child;
  }
  return null;
}

// ResizeObserver misses a pure translation (especially the opening dock).
// Follow finite motion of the slot and its parents only, never page spinners.
function moving(slot: HTMLElement): boolean {
  for (let node: Element | null = slot; node; node = node.parentElement) {
    if (node.getAnimations?.().some((animation) =>
      (animation.pending || animation.playState === 'running') &&
      Number.isFinite(animation.effect?.getComputedTiming().endTime))) return true;
  }
  return false;
}

/** Watch a visible browser slot. No animation frames, layout reads or full
 * overlay queries run at rest. Hiding must work even while rAF is suspended. */
export function watchBrowserFrame(slot: HTMLElement, owner: FrameOwner, block: (blocked: boolean) => void) {
  let disposed = false;
  let raf: number | null = null;
  let overlay = document.querySelector(BROWSER_DOM_OVERLAY_SELECTOR);
  let motionUntil = performance.now() + 1000;
  function schedule() {
    if (disposed || raf !== null || overlay || !slot.isConnected || !windowVisible()) return;
    raf = requestAnimationFrame(() => {
      raf = null;
      if (disposed || overlay) return;
      if (!slot.isConnected || !windowVisible()) {
        owner.place(null);
        return;
      }
      owner.place(computeBrowserFrame(slot.getBoundingClientRect(), true));
      if (performance.now() < motionUntil && moving(slot)) schedule();
    });
  }
  function update() {
    if (disposed) return;
    block(overlay !== null);
    if (overlay || !slot.isConnected || !windowVisible()) {
      if (raf !== null) cancelAnimationFrame(raf);
      raf = null;
      owner.place(null);
    } else {
      motionUntil = performance.now() + 1000;
      schedule();
    }
  }
  function motion(event: Event) {
    if (!(event.target instanceof Element) || !event.target.contains(slot)) return;
    motionUntil = performance.now() + 1000;
    schedule();
  }
  function scroll(event: Event) {
    const target = event.target;
    if (target === window || target === document ||
        (target instanceof Element && target.contains(slot))) schedule();
  }

  const changes = new MutationObserver((records) => {
    if (disposed) return;
    const previous = overlay;
    if (overlay) {
      // Menus may overlap. Find a successor only when this one disappears.
      if (!overlay.isConnected || !overlay.matches(BROWSER_DOM_OVERLAY_SELECTOR)) {
        overlay = document.querySelector(BROWSER_DOM_OVERLAY_SELECTOR);
      }
    } else {
      for (const record of records) {
        overlay = addedOverlay(record);
        if (overlay) break;
      }
    }
    if (previous !== overlay || !slot.isConnected) update();
    else if (!overlay && records.some((record) => record.type === 'attributes'
      ? record.target.contains(slot)
      : record.target === slot.parentElement || Array.from(record.addedNodes).some((node) => node.contains(slot)))) {
      schedule();
    }
  });
  changes.observe(document, {
    childList: true, subtree: true, attributes: true,
    attributeFilter: ['class', 'style', 'hidden', 'open', 'data-zoom', 'data-layout'],
  });
  const sizes = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule);
  for (let node: Element | null = slot; node; node = node.parentElement) sizes?.observe(node);
  const movements = ['transitionrun', 'transitionstart', 'transitionend', 'transitioncancel',
    'animationstart', 'animationend', 'animationcancel'];
  for (const event of movements) document.addEventListener(event, motion, true);
  window.addEventListener('resize', schedule);
  window.addEventListener('scroll', scroll, true);
  window.addEventListener('focus', owner.retry);
  window.visualViewport?.addEventListener('resize', schedule);
  window.visualViewport?.addEventListener('scroll', schedule);
  const unwatch = watchVisibility(update);
  update();
  return () => {
    disposed = true;
    changes.disconnect();
    sizes?.disconnect();
    if (raf !== null) cancelAnimationFrame(raf);
    for (const event of movements) document.removeEventListener(event, motion, true);
    window.removeEventListener('resize', schedule);
    window.removeEventListener('scroll', scroll, true);
    window.removeEventListener('focus', owner.retry);
    window.visualViewport?.removeEventListener('resize', schedule);
    window.visualViewport?.removeEventListener('scroll', schedule);
    unwatch();
  };
}
