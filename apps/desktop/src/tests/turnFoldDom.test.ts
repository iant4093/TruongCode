// @vitest-environment jsdom
import { act, createElement, createRef, useLayoutEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { TranscriptTurns, TurnCard } from '../components/TurnCard';
import { buildTurnsFromMessages, createTurn } from '../lib/ledger';
import { MIN_STAGED_TURNS } from '../lib/transcriptMount';
import { MESSAGE_ID, userMessage } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('keeps Read more below the folded prompt and sticks only Show less while expanded', async () => {
  // jsdom gives import.meta.url an HTTP origin and Vitest stubs CSS imports.
  const { readFileSync } = await import('node:fs' as string) as { readFileSync(path: string, encoding: 'utf8'): string };
  const { resolve } = await import('node:path' as string) as { resolve(...parts: string[]): string };
  const styles = readFileSync(resolve(expect.getState().testPath!, '../../styles/workbench.css'), 'utf8');
  const style = document.createElement('style');
  style.textContent = styles.match(/^[^\n{}]*\.turn-fold-toggle[^\n{}]*\{[^}]*\}/gm)?.join('\n') ?? '';
  document.head.append(style);
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const text = Array.from({ length: 24 }, (_, i) => 'Source line ' + i).join('\n');
  const turn = buildTurnsFromMessages([userMessage(MESSAGE_ID, text)])[0]!;
  const noop = () => {};
  try {
    act(() => root.render(createElement(TurnCard, {
      turn, selectedCallId: null, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
      sessionLinks: new Map(), onOpenSessionLink: noop, foldUserMessages: true,
    })));
    const toggle = container.querySelector<HTMLButtonElement>('.turn-fold-toggle')!;
    const message = document.getElementById(toggle.getAttribute('aria-controls')!)!;
    expect(style.sheet?.cssRules.length).toBeGreaterThan(1);
    expect(message.nextElementSibling).toBe(toggle);
    expect(message.classList.contains('is-folded')).toBe(true);
    expect(toggle.textContent).toBe('Read more');
    expect(getComputedStyle(toggle).position).toBe('static');
    toggle.focus();
    act(() => toggle.click());
    expect(document.activeElement).toBe(toggle);
    expect(toggle.textContent).toBe('Show less');
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(getComputedStyle(toggle).position).toBe('sticky');
    expect(message.textContent).toBe(text);

    // jsdom cannot size containers. Apply just the matching shell rules
    // while the real expanded prompt and its focused toggle stay mounted.
    const base = styles.match(/^\.turn-fold-toggle[^\n{}]*\{[^}]*\}/gm)?.join('\n') ?? '';
    const sizes = [...styles.matchAll(/^@container workbench-shell \(max-width: (\d+)px\) \{([\s\S]*?)^\}/gm)];
    container.className = 'workbench-scroll';
    for (const [width, position] of [[104, 'static'], [160, 'static'], [161, 'sticky'], [680, 'sticky']] as const) {
      style.textContent = base + '\n' + sizes
        .filter(([, max, rules]) => width <= Number(max) && rules.includes('.turn-fold-toggle'))
        .map(([, , rules]) => rules).join('\n');
      expect(getComputedStyle(toggle).position).toBe(position);
      expect(getComputedStyle(toggle).marginInline).toBe(position === 'static' ? '-6px' : '0px');
      expect(document.activeElement).toBe(toggle);
      expect(toggle.getAttribute('aria-expanded')).toBe('true');
      expect(message.textContent).toBe(text);
    }
    act(() => toggle.click());
    expect(document.activeElement).toBe(toggle);
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(getComputedStyle(toggle).position).toBe('static');
  } finally {
    act(() => root.unmount());
    container.remove();
    style.remove();
  }
});

it('records only the reader’s explicit choice, never Find or focus-based reveals', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const turn = buildTurnsFromMessages([userMessage(MESSAGE_ID, 'Long request\n'.repeat(28))])[0]!;
  const folds = { restore: vi.fn(() => null), change: vi.fn() };
  const noop = () => {};
  const show = (revealPrompts: boolean) => act(() => root.render(createElement(TurnCard, {
    turn, onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
    sessionLinks: new Map(), onOpenSessionLink: noop, foldUserMessages: true, promptFolds: folds, revealPrompts,
  })));
  const toggle = () => host.querySelector<HTMLButtonElement>('.turn-fold-toggle')!;
  try {
    await show(false);
    await show(true);
    expect(toggle()).toBeNull();
    await show(false);
    expect(toggle().textContent).toBe('Read more');
    const content = host.querySelector<HTMLElement>('.turn-bubble-text')!;
    content.tabIndex = 0;
    act(() => content.focus());
    expect(toggle().textContent).toBe('Show less');
    expect(folds.change).not.toHaveBeenCalled();
    act(() => toggle().click());
    act(() => toggle().click());
    expect(folds.change.mock.calls).toEqual([[turn.request, false], [turn.request, true]]);
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

it.each(['click', 'type', 'timeout', 'replace'])('rejects a delayed expansion after %s', async (kind) => {
  vi.useFakeTimers();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let resolve!: (valid: boolean) => void;
  const checked = new Promise<boolean>(done => { resolve = done; });
  const folds = { restore: vi.fn((): Promise<boolean> | null => null).mockReturnValueOnce(checked), change: vi.fn() };
  const noop = () => {};
  const show = (content: string) => act(() => root.render(createElement(TurnCard, {
    turn: buildTurnsFromMessages([userMessage(MESSAGE_ID, content.repeat(25))])[0]!,
    onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop, sessionLinks: new Map(),
    onOpenSessionLink: noop, foldUserMessages: true, promptFolds: folds,
  })));
  const toggle = () => host.querySelector<HTMLButtonElement>('.turn-fold-toggle')!;
  try {
    await show('prompt\n');
    expect(toggle().textContent).toBe('Read more');
    if (kind === 'click') {
      act(() => toggle().click());
      act(() => toggle().click());
    } else if (kind === 'type') {
      host.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }));
    } else if (kind === 'timeout') {
      vi.advanceTimersByTime(1000);
    } else {
      await show('edited\n');
    }
    await act(async () => { resolve(true); });
    expect(toggle().textContent).toBe('Read more');
    expect(vi.getTimerCount()).toBe(0);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.useRealTimers();
  }
});

function prompt(text: string, key = text) {
  const noop = () => {};
  return createElement(TurnCard, {
    key, turn: buildTurnsFromMessages([userMessage(MESSAGE_ID, text)])[0]!,
    onSelectTool: noop, onForkHere: noop, onRewindHere: noop, onQuote: noop,
    sessionLinks: new Map(), onOpenSessionLink: noop, foldUserMessages: true,
  });
}

function measurements(observable = true) {
  const host = document.createElement('div');
  const style = document.createElement('style');
  style.textContent = '.turn-bubble-text > div { line-height: 20px; }';
  document.head.append(style);
  document.body.append(host);
  const root = createRoot(host);
  const log: string[] = [];
  const observers = new Map<Element, () => void>();
  const size = { height: 252 };
  vi.stubGlobal('ResizeObserver', observable ? class {
    constructor(private read: () => void) {}
    observe(node: Element) { observers.set(node, this.read); }
    disconnect() {
      for (const [node, read] of observers) if (read === this.read) observers.delete(node);
    }
  } : undefined);
  const height = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
    if (!this.matches('.turn-bubble-text > div')) return 0;
    log.push('read ' + this.textContent);
    return size.height;
  });
  const done = () => {
    act(() => root.unmount());
    height.mockRestore();
    vi.unstubAllGlobals();
    host.remove();
    style.remove();
  };
  return { host, root, log, observers, size, done };
}

it('reads newly mounted prompt heights after sibling layout effects and before parent positioning', () => {
  const { host, root, log, observers, done } = measurements();
  function Reply({ label }: { label: string }) {
    useLayoutEffect(() => { log.push('write ' + label); });
    return null;
  }
  function Panel({ label, finding }: { label: string; finding: boolean }) {
    useLayoutEffect(() => { log.push('position'); });
    return createElement(TranscriptTurns, { finding, children: [
      prompt('First ' + label, 'a'), createElement(Reply, { key: 'r', label }),
      prompt('Second ' + label, 'b'), createElement(Reply, { key: 's', label }),
    ] });
  }
  const show = (label: string, finding = false) => act(() => root.render(createElement(Panel, { label, finding })));
  try {
    for (const label of ['old', 'new']) {
      log.length = 0;
      show(label);
      expect(log).toEqual(['write ' + label, 'write ' + label, 'read First ' + label, 'read Second ' + label, 'position']);
      expect(host.querySelectorAll('.turn-fold-toggle')).toHaveLength(2);
    }
    show('new', true);
    expect(host.querySelector('.turn-fold-toggle')).toBeNull();
    show('new');
    expect(host.querySelectorAll('.turn-fold-toggle')).toHaveLength(2);
  } finally {
    done();
  }
  expect(observers.size).toBe(0);
});

it('measures older prompts before restoring the scroll anchor when navigation finishes a staged list', () => {
  const { host, root, log, done } = measurements();
  const controller = createRef<TranscriptTurns>();
  const stage = Array.from({ length: MIN_STAGED_TURNS }, (_, i) => createTurn('id-' + i, null, i));
  const scroller = document.createElement('div');
  document.body.append(scroller);
  host.className = 'transcript-content';
  scroller.append(host);
  scroller.getBoundingClientRect = () => new DOMRect(0, 0, 680, 320);
  const children = stage.map((row, i) => i ? createElement('article', {
    key: row.id, 'data-turn-id': row.id,
    ref: (node: HTMLElement | null) => {
      if (node) node.getBoundingClientRect = () => new DOMRect(
        0, Array.from(node.parentElement!.children).indexOf(node) * 48 - scroller.scrollTop, 680, 48,
      );
    },
  }, row.id) : prompt('Oldest'));
  const count = () => host.querySelector('.turns')!.children.length;
  Object.defineProperties(scroller, {
    scrollHeight: { get() { log.push('height ' + count()); return count() * 48; } },
    clientHeight: { value: 320 },
  });
  vi.stubGlobal('requestAnimationFrame', () => 1);
  vi.stubGlobal('cancelAnimationFrame', () => {});
  try {
    act(() => root.render(createElement(TranscriptTurns, {
      ref: controller, stage, finding: false, following: true, scroller: { current: scroller }, children,
    })));
    expect(count()).toBeLessThan(stage.length);
    scroller.scrollTop = scroller.scrollHeight - scroller.clientHeight;
    log.length = 0;
    act(() => controller.current!.finish());
    expect(log).toContain('read Oldest');
    expect(log.indexOf('read Oldest')).toBeLessThan(log.indexOf('height ' + stage.length));
    expect(scroller.scrollTop).toBe(stage.length * 48 - scroller.clientHeight);
    expect(host.querySelector('.turn-fold-toggle')?.textContent).toBe('Read more');
  } finally {
    done();
    scroller.remove();
  }
});

it.each(['standalone', 'child only', 'no observer'] as const)(
  'measures %s changes immediately and ignores callbacks for a superseded or unmounted prompt', mode => {
    const { host, root, log, observers, size, done } = measurements(mode !== 'no observer');
    let change!: (next: string) => void;
    function Child() {
      const [text, setText] = useState('Short');
      change = setText;
      return prompt(text, 'row');
    }
    const inner = () => host.querySelector('.turn-bubble-text > div')!;
    const toggle = () => host.querySelector('.turn-fold-toggle');
    let old: (() => void) | undefined;
    try {
      size.height = 240;
      const children = createElement(Child);
      act(() => root.render(mode === 'standalone' ? children
        : createElement(TranscriptTurns, { finding: false, children })));
      expect(log).toEqual(['read Short']);
      expect(toggle()).toBeNull();
      old = observers.get(inner());
      size.height = 260;
      act(() => change('Wrapped'));
      expect(toggle()?.textContent).toBe('Read more');
      size.height = 240;
      if (mode !== 'no observer') {
        expect(old).toBeDefined();
        act(() => old!());
        expect(log).toEqual(['read Short', 'read Wrapped']);
        expect(toggle()).toBeTruthy();
        act(() => observers.get(inner())!());
        expect(toggle()).toBeNull();
      }
    } finally {
      done();
    }
    expect(observers.size).toBe(0);
    old?.();
  },
);
