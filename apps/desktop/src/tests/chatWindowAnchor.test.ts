// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { captureChatWindowAnchor } from '../lib/chatWindowAnchor';

afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

function pane() {
  document.body.innerHTML = `<div class="chat-window-log"><div class="chat-window-column">
    <article class="chat-window-message">Before</article>
    <article class="chat-window-message" data-role="assistant">An answer that wraps across many lines</article>
  </div></div>`;
  const log = document.querySelector<HTMLElement>('.chat-window-log')!;
  const articles = log.querySelectorAll('article');
  const item = articles[1];
  const node = item.firstChild as Text;
  const geometry = { height: 240, width: 440, content: 1700, row: 730, line: 280 };
  log.scrollTop = 1000;
  Object.defineProperties(log, {
    clientHeight: { get: () => geometry.height },
    clientWidth: { get: () => geometry.width },
    scrollHeight: { get: () => geometry.content },
  });
  log.getBoundingClientRect = () => new DOMRect(0, 80, geometry.width * 1.2, geometry.height * 1.2);
  const y = () => 80 + (geometry.row - log.scrollTop) * 1.2;
  articles[0].getBoundingClientRect = () => new DOMRect(0, y() - 720, 360, 700);
  item.getBoundingClientRect = () => new DOMRect(0, y(), 360, 960);
  return { log, geometry, item, node, y };
}

it.each(['standard', 'webkit'])('retains a %s character through a clamp, appended text and rewrap at 120%%', method => {
  const { log, geometry, node, y } = pane();
  const caret = document.createRange();
  caret.setStart(node, 7);
  caret.collapse(true);
  const api = method === 'webkit' ? 'caretRangeFromPoint' : 'caretPositionFromPoint';
  const previous = Object.getOwnPropertyDescriptor(document, api);
  Object.defineProperty(document, api, { configurable: true, value: () =>
    method === 'webkit' ? caret : { offsetNode: node, offset: 7 } });
  const create = document.createRange.bind(document);
  vi.spyOn(document, 'createRange').mockImplementation(() => {
    const range = create();
    range.getBoundingClientRect = () => new DOMRect(200, y() + geometry.line * 1.2, 10, 22);
    return range;
  });
  try {
    const restore = captureChatWindowAnchor(log)!;
    Object.assign(geometry, { height: 660, width: 860, row: 560, content: 1120, line: 110 });
    log.scrollTop = 460;
    expect(restore()).toBe(true);
    expect(restore()).toBe(true); // Native scroll acknowledgement at the clamp.
    expect(log.scrollTop).toBe(460);
    node.data += ' and a live suffix';
    Object.assign(geometry, { height: 240, width: 440, content: 1900, row: 730, line: 280 });
    expect(restore()).toBe(true);
    expect(log.scrollTop).toBeCloseTo(1000);
    geometry.width = 370;
    geometry.line = 340;
    expect(restore()).toBe(true);
    expect(log.scrollTop).toBeCloseTo(1060);
    node.data = 'A different reply';
    geometry.width = 420;
    expect(restore()).toBe(false);
    expect(log.scrollTop).toBeCloseTo(1060);
  } finally {
    if (previous) Object.defineProperty(document, api, previous);
    else Reflect.deleteProperty(document, api);
  }
});

it.each(['scroll', 'role', 'replacement', 'unmount', 'inert'] as const)(
  'uses the message without a caret and releases it on %s', change => {
    const { log, geometry, item } = pane();
    const restore = captureChatWindowAnchor(log)!;
    geometry.row = 450;
    geometry.height = 320;
    expect(restore()).toBe(true);
    expect(log.scrollTop).toBeCloseTo(720);
    if (change === 'scroll') log.scrollTop = 130;
    else {
      geometry.height = 300;
      geometry.row = 420;
      if (change === 'role') item.dataset.role = 'user';
      if (change === 'replacement') item.replaceWith(item.cloneNode(true));
      if (change === 'unmount') log.remove();
      if (change === 'inert') log.setAttribute('inert', '');
    }
    expect(restore()).toBe(false);
    expect(log.scrollTop).toBeCloseTo(change === 'scroll' ? 130 : 720);
  },
);
