import { expect, it } from 'vitest';
import { composerKey, composerKeyHints } from '../lib/composerKeys';
import { confirmEnterLayout, currentEnterLayout, reviewEnterLayout, type EnterLayout } from '../lib/composerShortcuts';
import { effectiveKeymap, resolveKeymapAction, sanitizeKeymapOverrides, type KeymapOverrides } from '../lib/keymap';

function preview(overrides: KeymapOverrides, mac: boolean, layout: EnterLayout = 'OpenCode') {
  const review = reviewEnterLayout(overrides, mac, layout);
  if (typeof review === 'string') throw Error(review);
  return review;
}

it.each([true, false])('matches the five OpenCode prompt actions with focused Enter shortcuts (Mac %s)', mac => {
  const defaults = effectiveKeymap({}, mac);
  expect(currentEnterLayout(defaults)).toBe('TruongCode');
  const review = preview({}, mac);
  const overrides = confirmEnterLayout({}, mac, review);
  expect(overrides).not.toBeNull();
  const map = effectiveKeymap(sanitizeKeymapOverrides(overrides, mac), mac);
  expect(currentEnterLayout(map)).toBe('OpenCode');
  const mod = mac ? { metaKey: true } : { ctrlKey: true };
  const enter = { key: 'Enter', code: 'Enter' };
  for (const [mods, owner] of [
    [{}, 'composerSend'],
    [{ shiftKey: true }, 'composerNewline'],
    [mod, 'composerQueue'],
    [{ ...mod, shiftKey: true }, 'composerQueue'],
    [{ altKey: true }, 'composerQueueFirst'],
    [{ altKey: true, shiftKey: true }, mac ? 'composerNewline' : 'composerInPlace'],
    [{ ctrlKey: true }, mac ? 'composerInPlace' : 'composerQueue'],
    [{ ctrlKey: true, shiftKey: true }, mac ? 'unboundEnter' : 'composerQueue'],
  ] as const) {
    const event = { ...enter, ...mods };
    expect(composerKey(event, map)).toBe(owner);
    expect(resolveKeymapAction(event, map)).toBeNull();
    expect(composerKey({ ...event, isComposing: true }, map)).toBeNull();
  }
  const hints = composerKeyHints(map, true);
  expect(hints.promptBusy).toContain('queues first');
  expect(hints.promptBusy).toContain('keeps your place');
  expect(hints.aria).toContain('Alt+Enter');
  expect(confirmEnterLayout(overrides!, mac, preview(overrides!, mac, 'TruongCode'))).toEqual({});
});

it('preserves other keyboard choices, including the first composer shortcut, in both directions', () => {
  const existing = sanitizeKeymapOverrides({
    toggleSidebar: ['F8'], composerSend: ['F2', 'Enter'], composerQueueFirst: ['F3'],
  }, true);
  expect(existing).toMatchObject({ toggleSidebar: ['F8'], composerSend: ['F2', 'Enter'], composerQueueFirst: ['F3'] });
  const next = confirmEnterLayout(existing, true, preview(existing, true))!;
  expect(next).toMatchObject({ toggleSidebar: ['F8'], composerSend: ['F2', 'Enter'], composerQueueFirst: ['F3', 'Alt+Enter'] });
  expect(confirmEnterLayout(next, true, preview(next, true, 'TruongCode'))).toEqual(existing);
});

it('refuses collisions, overfull bindings, repeated, stale or cross-platform confirmation', () => {
  const old = sanitizeKeymapOverrides({ focusComposer: ['Ctrl+Enter'] }, true);
  expect(currentEnterLayout(effectiveKeymap(old, true))).toBe('Custom');
  expect(reviewEnterLayout(old, true, 'OpenCode')).toContain('already used');
  expect(reviewEnterLayout({ composerQueueFirst: ['F2', 'F3', 'F4', 'F8'] }, true, 'OpenCode')).toContain('make room');
  const offer = preview({}, true);
  const next = confirmEnterLayout({}, true, offer)!;
  expect(confirmEnterLayout(next, true, offer)).toBeNull();
  expect(confirmEnterLayout({ toggleSidebar: [] }, true, offer)).toBeNull();
  expect(confirmEnterLayout({}, false, offer)).toBeNull();
  expect(confirmEnterLayout(old, true, offer)).toBeNull();
});
