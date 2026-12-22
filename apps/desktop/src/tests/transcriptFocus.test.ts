// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import { loadedPromptLabel, moveTranscriptFocus, transcriptShortcuts } from '../lib/transcript';

afterEach(() => {
  document.getSelection()?.removeAllRanges();
  document.body.replaceChildren();
});

function fixture() {
  document.body.innerHTML = '<div class="workbench-shell">' +
    '<header class="session-panel-header"><button disabled>Back</button><button id="history">Forward</button></header>' +
    '<div class="workbench-scroll" role="region" tabindex="0"><article>Review<button id="copy">Copy</button></article></div>' +
    '<div class="composer-dock"><textarea class="composer-input">Draft</textarea><button id="send">Send</button></div>' +
    '</div><textarea id="editor"></textarea>';
  const get = (selector: string) => document.querySelector<HTMLElement>(selector)!;
  const region = get('.workbench-scroll');
  const input = get('.composer-input') as HTMLTextAreaElement;
  function press(options: KeyboardEventInit = {}, custom = false, source = document.activeElement) {
    const event = new KeyboardEvent('keydown', { key: 'F6', bubbles: true, cancelable: true, ...options });
    let moved = false;
    source!.addEventListener('keydown', () => {
      moved = moveTranscriptFocus(event, region, custom ? { byChord: { F6: 'nextTab' } } : undefined);
    }, { once: true });
    source!.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(moved);
    return moved;
  }
  return { region, input, get, press };
}

describe('transcript focus', () => {
  it('moves in both directions past nested controls, without scrolling or activating them', () => {
    const { region, get, press, input } = fixture();
    region.scrollTop = 730;
    get('#copy').focus();
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(get('#history'));
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(region);
    expect(press({ shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(get('#history'));
    expect(press({ shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(press({ shiftKey: true })).toBe(true);
    expect(document.activeElement).toBe(region);
    expect(region.scrollTop).toBe(730);
    expect(input.value).toBe('Draft');
  });

  it('leaves Tab, page reading, native editing and configured bindings alone', () => {
    const { region, input, press } = fixture();
    region.focus();
    for (const key of ['Tab', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', ' ', 'F7']) {
      expect(press({ key })).toBe(false);
    }
    for (const options of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }, { repeat: true }, { isComposing: true }]) {
      expect(press(options)).toBe(false);
    }
    expect(press({}, true)).toBe(false);
    expect(transcriptShortcuts({ byChord: { F6: 'nextTab' } })).toBe('Shift+F6');
    expect(transcriptShortcuts({ byChord: { F6: 'nextTab', 'Shift+F6': 'prevTab' } })).toBeUndefined();
    expect(document.activeElement).toBe(region);
    input.focus();
    input.setSelectionRange(1, 4);
    expect(press()).toBe(false);
    expect([input.selectionStart, input.selectionEnd]).toEqual([1, 4]);
  });

  it('preserves selected text and refuses overlay, sibling editor and stale events', () => {
    const { region, get, press } = fixture();
    region.focus();
    const selection = document.getSelection()!;
    selection.selectAllChildren(get('article'));
    expect(press()).toBe(false);
    expect(selection.toString()).toBe('ReviewCopy');
    selection.removeAllRanges();
    const overlay = document.createElement('div');
    overlay.setAttribute('role', 'dialog');
    document.body.append(overlay);
    expect(press()).toBe(false);
    overlay.remove();
    get('#editor').focus();
    expect(press()).toBe(false);
    expect(press({}, false, region)).toBe(false);
    region.remove();
    expect(press()).toBe(false);
    expect(document.activeElement).toBe(get('#editor'));
  });

  it('skips unavailable controls and never traps focus when no other region is available', () => {
    const { region, get, press } = fixture();
    region.focus();
    get('.composer-dock').setAttribute('inert', '');
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(get('#history'));
    region.focus();
    get('.session-panel-header').setAttribute('aria-hidden', 'true');
    expect(press()).toBe(false);
    expect(document.activeElement).toBe(region);
  });
});

it('reports the loaded subset and never reads prompts, uploads or output for a live jump', () => {
  const request = { id: 'user', createdAt: 42, get text(): string { throw Error('private'); } };
  const rows = [
    { id: 'assistant', request: null }, { id: 'queued', request, steerPending: true },
    ...Array.from({ length: 300 }, (_, i) => ({ id: 'row-' + i, request })),
  ];
  expect(loadedPromptLabel(rows, 'assistant')).toBeNull();
  expect(loadedPromptLabel(rows, 'queued')).toBeNull();
  expect(loadedPromptLabel(rows, 'row-0')).toBe('Prompt 1 of 300 loaded');
  expect(loadedPromptLabel(rows, 'row-299')).toBe('Prompt 300 of 300 loaded');
  expect(loadedPromptLabel(rows.slice(-30), 'row-0')).toBeNull();
  expect(loadedPromptLabel(rows.slice(-30), 'row-270')).toBe('Prompt 1 of 30 loaded');
});
