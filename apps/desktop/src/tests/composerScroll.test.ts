import { expect, it } from 'vitest';
import { ComposerScroll } from '../lib/composerScroll';
import { clearSessionDrafts } from '../lib/drafts';

const text = 'A sample draft';
function field(scrollTop = 45, value = text) {
  return { scrollTop, value, selectionStart: 1, selectionEnd: 4, selectionDirection: 'backward', dataset: {} } as HTMLTextAreaElement;
}

it('requires the same workspace, chat creation time and saved draft, including unnamed drafts', () => {
  const memory = new ComposerScroll(() => text);
  const chat = memory.viewport('/a', 'id', 4);
  for (const wrong of [memory.viewport('/A', 'id', 4), memory.viewport('/a', 'id', 5)]) {
    chat.remember(field());
    expect(wrong.take(field())).toBeUndefined();
  }
  chat.remember(field());
  const pending = memory.viewport('/a', null);
  pending.remember(field(72));
  expect(memory.viewport('/a', 'other', 4).take(field())).toBeUndefined();
  expect(memory.viewport('/b', null).take(field())).toBeUndefined();
  expect(chat.take(field())).toEqual({ top: 45, start: 1, end: 4, direction: 'backward' });
  expect(pending.take(field())?.top).toBe(72);
  expect(pending.take(field())).toBeUndefined();
  chat.remember(field());
  expect(chat.take(field(0, 'x'.repeat(text.length)))).toBeUndefined();
});

it('never restores transient previews, in-progress IME, deleted drafts or invalid scroll values', () => {
  const memory = new ComposerScroll(() => text);
  const chat = memory.viewport('/a', 'id', 4);
  for (const preview of ['', '/btw ask', 'different history']) {
    chat.remember(field(30, preview));
    expect(chat.take(field())).toBeUndefined();
  }
  const composing = field();
  composing.dataset.composing = 'true';
  chat.remember(composing);
  expect(chat.take(field())).toBeUndefined();
  chat.remember(field());
  memory.forget('/a', 'id');
  expect(chat.take(field())).toBeUndefined();
  for (const top of [0, -100, Number.NaN, Infinity]) {
    chat.remember(field(top));
    expect(chat.take(field())?.top).toBe(0);
  }
});

it('keeps at most 64 recently parked positions per window', () => {
  const memory = new ComposerScroll(() => text);
  const chat = (n: number) => memory.viewport('/a', String(n), 4);
  for (let i = 0; i < 64; i++) chat(i).remember(field(i));
  chat(0).remember(field(25));
  chat(64).remember(field(27));
  expect(chat(1).take(field())).toBeUndefined();
  expect(chat(0).take(field())?.top).toBe(25);
  expect(chat(64).take(field())?.top).toBe(27);
});

it('removes exact named session drafts without mapping empty IDs to the new thread', () => {
  const drafts = { new: 'pending', 'session:chat': 'draft', 'session:chat2': 'other' };
  expect(clearSessionDrafts(drafts, new Set(['', ' chat', 'chat3']))).toBe(drafts);
  expect(clearSessionDrafts(drafts, new Set(['chat']))).toEqual({ new: 'pending', 'session:chat2': 'other' });
  expect(drafts['session:chat']).toBe('draft');
});
