// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import { leavePromptFocus, loadedPromptLabel, moveTranscriptFocus, promptFocus, transcriptShortcuts } from '../lib/transcript';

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

describe('prompt navigation focus', () => {
  function destination() {
    const surface = fixture();
    const { region, get } = surface;
    region.innerHTML = '<section class="transcript-content"><div class="turns">' +
      '<article data-prompt-turn data-turn-id="new" aria-current="true">' +
      '<span role="heading" data-prompt-focus tabindex="-1"></span><button>Read more</button></article>' +
      '</div></section>';
    region.focus();
    return { ...surface, heading: get('[data-prompt-focus]') };
  }

  it('allows a reader jump from context and moves only to the requested article', () => {
    const { region, heading, input, press } = destination();
    expect(promptFocus(region, 'usage', false, 'new')).toBeNull();
    expect(promptFocus(region, input, true, 'new')).toBeNull();
    promptFocus(region, region, false, 'wrong')!();
    expect(document.activeElement).toBe(region);
    promptFocus(region, 'usage', true, 'new')!();
    expect(document.activeElement).toBe(heading);
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(promptFocus(region, region, false, 'new')).toBeNull();
  });

  it('keeps page navigation available when scrolling unmounts the focused heading', () => {
    const { region, heading, input, press } = destination();
    heading.focus();
    leavePromptFocus(region);
    heading.remove();
    expect(document.activeElement).toBe(region);
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(input);
    leavePromptFocus(region);
    expect(document.activeElement).toBe(input);
  });

  it('accepts the committed replacement of the old heading or dismissed palette', () => {
    const { region, heading } = destination();
    const menu = document.body.appendChild(document.createElement('div'));
    menu.className = 'palette-panel';
    const field = menu.appendChild(document.createElement('input'));
    field.focus();
    const move = promptFocus(region, region, false, 'new')!;
    menu.remove();
    move();
    expect(document.activeElement).toBe(heading);
    const end = promptFocus(region, heading, false, null)!;
    heading.remove();
    end();
    expect(document.activeElement).toBe(region);
  });

  it.each(['dialog', 'inert', 'field', 'detached', 'selection'])('refuses an interrupted focus change: %s', reason => {
    const { region, heading, input } = destination();
    const move = promptFocus(region, region, false, 'new')!;
    switch (reason) {
      case 'dialog': document.body.appendChild(document.createElement('div')).setAttribute('role', 'dialog'); break;
      case 'inert': region.setAttribute('inert', ''); break;
      case 'field': input.focus(); break;
      case 'detached': region.remove(); break;
      case 'selection': {
        document.getSelection()!.selectAllChildren(region.querySelector('button')!);
        expect(promptFocus(region, region, true, 'new')).toBeNull();
        break;
      }
    }
    const current = document.activeElement;
    move();
    expect(document.activeElement).toBe(current);
    expect(document.activeElement).not.toBe(heading);
    if (reason === 'selection') expect(document.getSelection()?.toString()).toBe('Read more');
  });
});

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

describe('workbench terminal region', () => {
  function panel() {
    const { region, input, get } = fixture();
    const workspace = document.body.appendChild(document.createElement('main'));
    workspace.className = 'workspace';
    const workbench = get('.workbench-shell');
    workspace.append(workbench);
    const terminal = workspace.appendChild(document.createElement('section'));
    terminal.className = 'terminal-panel';
    terminal.innerHTML = '<div class="terminal-pane is-active" data-status="running">' +
      '<div class="xterm"><textarea id="area"></textarea></div></div>' +
      '<div class="terminal-pane" data-status="running"><textarea id="other"></textarea></div>';
    const area = get('#area') as HTMLTextAreaElement;
    const other = get('#other') as HTMLTextAreaElement;
    function press(shiftKey = false, active: HTMLTextAreaElement | null = area, blank = false) {
      const event = new KeyboardEvent('keydown', { key: 'F6', shiftKey, bubbles: true, cancelable: true });
      let moved = false;
      const target = document.activeElement!;
      target.addEventListener('keydown', () => {
        moved = moveTranscriptFocus(event, blank ? null : region, undefined, active);
      }, { once: true });
      target.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(moved);
      return moved;
    }
    return { region, input, area, other, terminal, workbench, get, press };
  }

  it('cycles into and out of only the registered shell in both directions', () => {
    const { region, input, area, get, press } = panel();
    region.scrollTop = 730;
    input.focus();
    for (const expected of [area, get('#history'), region, input]) {
      expect(press()).toBe(true);
      expect(document.activeElement).toBe(expected);
    }
    for (const expected of [region, get('#history'), area, input]) {
      expect(press(true)).toBe(true);
      expect(document.activeElement).toBe(expected);
    }
    expect(input.value).toBe('Draft');
    expect(region.scrollTop).toBe(730);
  });

  it('keeps new threads reachable before there is a transcript', () => {
    const { workbench, input, area, get, region, press } = panel();
    get('.session-panel-header').remove();
    region.remove();
    workbench.classList.add('is-empty');
    area.focus();
    expect(press(false, area, true)).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(press(true, area, true)).toBe(true);
    expect(document.activeElement).toBe(area);
    expect(press(false)).toBe(false); // A stale non-null transcript cannot fall back.
  });

  it('refuses a stale pane, covered workbench, selected text, overlay and unrelated workspace', () => {
    const { workbench, input, area, other, terminal, get, press } = panel();
    other.focus();
    expect(press()).toBe(false);
    expect(press(false, other)).toBe(false);
    area.focus();
    expect(press(false, null)).toBe(false);
    workbench.setAttribute('inert', '');
    expect(press()).toBe(false);
    workbench.removeAttribute('inert');
    const overlay = document.body.appendChild(document.createElement('div'));
    overlay.setAttribute('role', 'dialog');
    expect(press()).toBe(false);
    overlay.remove();
    input.focus();
    input.setSelectionRange(1, 4);
    expect(press()).toBe(false);
    expect(input.value.slice(input.selectionStart, input.selectionEnd)).toBe('raf');
    input.setSelectionRange(2, 2);
    terminal.setAttribute('aria-hidden', 'true');
    expect(press()).toBe(true);
    expect(document.activeElement).toBe(get('#history'));
    terminal.removeAttribute('aria-hidden');
    document.body.append(terminal);
    area.focus();
    expect(press()).toBe(false);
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
