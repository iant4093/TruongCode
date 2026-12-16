// @vitest-environment jsdom
// T46 DOM-level tests: resolving transcript selections to quote drafts (role,
// turn/message anchor, normalization), refusing inputs/buttons/menus/cross-
// message selections, classifying message-menu zones, keyboard message-menu
// targets, and clearing the selection.

import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  clearTranscriptSelection,
  keyboardMessageMenuTrigger,
  quoteMessageZone,
  resolveQuoteAnchor,
  resolveQuoteSelection,
} from '../lib/messageQuotesDom';

const FIXTURE = `
<div id="app">
  <div class="turns">
    <article class="turn" data-turn-id="turn-1">
      <div class="turn-request-row">
        <div class="turn-bubble" data-quote-role="user" data-quote-message-id="user-1">
          <div class="turn-bubble-text" id="user-text">User message with <strong id="user-bold">bold</strong> words.</div>
          <button type="button" id="user-button"><span id="user-button-text">Preview image</span></button>
        </div>
      </div>
      <div class="turn-response">
        <div class="turn-feed" data-quote-role="assistant" data-quote-message-id="assistant-2">
          <div class="md-body" id="md-body">
            <p id="p1">Assistant first paragraph.</p>
            <pre class="md-code"><code id="code1">const value = 1;</code></pre>
            <p id="p2">Second paragraph.</p>
            <p id="p3"><button type="button" id="copy-code">Copy</button></p>
          </div>
          <div class="md-streaming" id="streaming">Streaming reply text.</div>
          <section class="tool-timeline">
            <pre class="tool-preview-pre" id="tool-output">tool output text</pre>
            <button type="button" id="tool-button">View diff</button>
          </section>
          <details class="reasoning"><div class="reasoning-body" id="reasoning-text">Reasoning text.</div></details>
          <details class="compaction-block"><div class="compaction-body"><div class="md-body"><p id="compaction-text">Compaction summary text.</p></div></div></details>
        </div>
        <div class="turn-notices" id="notice">Notice text.</div>
        <div class="turn-actions"><button type="button" id="copy-response">Copy response</button></div>
      </div>
    </article>
    <article class="turn" data-turn-id="turn-2">
      <div class="turn-request-row">
        <div class="turn-bubble" data-quote-role="user" data-quote-message-id="user-2">
          <div class="turn-bubble-text" id="user2-text">Second user message.</div>
        </div>
      </div>
      <div class="turn-response">
        <div class="turn-feed" data-quote-role="assistant">
          <div class="md-body" id="md-body-2"><p id="p4">Second assistant paragraph.</p></div>
        </div>
        <div class="turn-actions"><button type="button" id="copy-2">Copy response</button></div>
      </div>
    </article>
  </div>
  <textarea id="composer">Draft prompt text in the composer.</textarea>
  <input id="search" value="search field text" />
  <div id="menu-text">Some menu text outside the transcript.</div>
</div>
`;

function el<T extends HTMLElement = HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) throw new Error(`fixture element #${id} missing`);
  return node as T;
}

function selectText(
  startNode: Node,
  startOffset: number,
  endNode: Node = startNode,
  endOffset: number = startOffset,
): Selection {
  const range = document.createRange();
  range.setStart(startNode, startOffset);
  range.setEnd(endNode, endOffset);
  const selection = window.getSelection();
  if (!selection) throw new Error('jsdom selection unavailable');
  selection.removeAllRanges();
  selection.addRange(range);
  return selection;
}

function selectAllOf(id: string, start = 0, end?: number): Selection {
  const node = el(id);
  const textNode = node.firstChild;
  if (!textNode) throw new Error(`#${id} has no text`);
  return selectText(textNode, start, textNode, end ?? (textNode.textContent ?? '').length);
}

beforeEach(() => {
  document.body.innerHTML = FIXTURE;
});

afterEach(() => {
  window.getSelection()?.removeAllRanges();
  document.body.innerHTML = '';
});

describe('T46 transcript selection resolution', () => {
  it('resolves a user bubble selection to role User with turn/message anchor', () => {
    const selection = selectAllOf('user-text', 0, 12); // "User message"
    const quote = resolveQuoteSelection(selection);
    expect(quote).not.toBeNull();
    expect(quote?.role).toBe('user');
    expect(quote?.turnId).toBe('turn-1');
    expect(quote?.messageId).toBe('user-1');
    expect(quote?.text).toBe('User message');
  });

  it('normalizes selected whitespace and supports a selection spanning inline elements', () => {
    const start = el('user-text').firstChild!;
    const bold = el('user-bold').firstChild!;
    const selection = selectText(start, 5, bold, 4); // "message with bold"
    const quote = resolveQuoteSelection(selection);
    expect(quote?.text).toBe('message with bold');
    expect(quote?.role).toBe('user');
  });

  it('resolves assistant prose to role Assistant with the assistant anchor', () => {
    const quote = resolveQuoteSelection(selectAllOf('p1'));
    expect(quote).toMatchObject({
      role: 'assistant',
      turnId: 'turn-1',
      messageId: 'assistant-2',
      text: 'Assistant first paragraph.',
    });
    // Streaming prose is assistant content too.
    expect(resolveQuoteSelection(selectAllOf('streaming'))).toMatchObject({
      role: 'assistant',
      turnId: 'turn-1',
      text: 'Streaming reply text.',
    });
  });

  it('allows selection quotes inside code blocks, tool output, reasoning and compaction summaries', () => {
    expect(resolveQuoteSelection(selectAllOf('code1'))).toMatchObject({
      role: 'assistant',
      turnId: 'turn-1',
      text: 'const value = 1;',
    });
    expect(resolveQuoteSelection(selectAllOf('tool-output'))).toMatchObject({
      role: 'assistant',
      turnId: 'turn-1',
      text: 'tool output text',
    });
    expect(resolveQuoteSelection(selectAllOf('reasoning-text'))?.text).toBe('Reasoning text.');
    expect(resolveQuoteSelection(selectAllOf('compaction-text'))?.text).toBe(
      'Compaction summary text.',
    );
  });

  it('allows a selection spanning two prose blocks of the same assistant message', () => {
    const selection = selectText(
      el('p1').firstChild!,
      0,
      el('p2').firstChild!,
      (el('p2').firstChild?.textContent ?? '').length,
    );
    const quote = resolveQuoteSelection(selection);
    expect(quote?.role).toBe('assistant');
    expect(quote?.turnId).toBe('turn-1');
    // Both paragraphs (plus the intervening code block text) stay quoted.
    expect(quote?.text.startsWith('Assistant first paragraph.')).toBe(true);
    expect(quote?.text).toContain('const value = 1;');
    expect(quote?.text.endsWith('Second paragraph.')).toBe(true);
  });

  it('never resolves a cross-message selection (user ↔ assistant or turn ↔ turn)', () => {
    const crossRoles = selectText(el('user-text').firstChild!, 0, el('p1').firstChild!, 9);
    expect(resolveQuoteSelection(crossRoles)).toBeNull();
    const crossTurns = selectText(el('p2').firstChild!, 0, el('p4').firstChild!, 6);
    expect(resolveQuoteSelection(crossTurns)).toBeNull();
    const intoActions = selectText(el('p2').firstChild!, 0, el('copy-response').firstChild!, 4);
    expect(resolveQuoteSelection(intoActions)).toBeNull();
  });

  it('never captures textarea, input, button or non-transcript text', () => {
    const composer = el<HTMLTextAreaElement>('composer');
    const textSelection = selectText(composer.firstChild!, 0, composer.firstChild!, 5);
    expect(textSelection.toString()).toBe('Draft');
    expect(resolveQuoteSelection(textSelection)).toBeNull();
    expect(resolveQuoteSelection(selectAllOf('user-button-text'))).toBeNull();
    expect(resolveQuoteSelection(selectAllOf('copy-code'))).toBeNull();
    expect(resolveQuoteSelection(selectAllOf('notice'))).toBeNull();
    expect(resolveQuoteSelection(selectAllOf('menu-text'))).toBeNull();
    // A selection starting in a button inside the message is excluded.
    expect(resolveQuoteSelection(selectAllOf('tool-button'))).toBeNull();
  });

  it('returns null for collapsed, missing or whitespace-only selections', () => {
    expect(resolveQuoteSelection()).toBeNull();
    const collapsed = selectText(el('p1').firstChild!, 3, el('p1').firstChild!, 3);
    expect(collapsed.isCollapsed).toBe(true);
    expect(resolveQuoteSelection(collapsed)).toBeNull();
    const whitespace = el('app').appendChild(document.createElement('div'));
    whitespace.textContent = '   ';
    whitespace.setAttribute('data-quote-role', 'assistant');
    const turn = document.createElement('article');
    turn.className = 'turn';
    turn.setAttribute('data-turn-id', 'turn-x');
    turn.appendChild(whitespace);
    el('app').appendChild(turn);
    expect(resolveQuoteSelection(selectAllOf('app') /* not in a turn */)).toBeNull();
  });

  it('tolerates an assistant container with no persisted message id (optimistic)', () => {
    const selection = selectAllOf('p4');
    const quote = resolveQuoteSelection(selection);
    expect(quote).toMatchObject({
      role: 'assistant',
      turnId: 'turn-2',
      messageId: null,
      text: 'Second assistant paragraph.',
    });
  });

  it('resolveQuoteAnchor validates role/attribute and excludes control elements', () => {
    expect(resolveQuoteAnchor(el('p1'))).toMatchObject({
      role: 'assistant',
      turnId: 'turn-1',
      messageId: 'assistant-2',
    });
    expect(resolveQuoteAnchor(el('copy-code'))).toBeNull();
    expect(resolveQuoteAnchor(el('composer'))).toBeNull();
    expect(resolveQuoteAnchor(null)).toBeNull();
    const noTurn = document.createElement('div');
    noTurn.setAttribute('data-quote-role', 'assistant');
    el('app').appendChild(noTurn);
    expect(resolveQuoteAnchor(noTurn)).toBeNull();
    const badRole = document.createElement('div');
    badRole.setAttribute('data-quote-role', 'tool');
    el('app').appendChild(badRole);
    expect(resolveQuoteAnchor(badRole)).toBeNull();
  });

  it('clears the live selection (and tolerates no selection)', () => {
    selectAllOf('p1');
    expect(window.getSelection()?.toString()).toBe('Assistant first paragraph.');
    clearTranscriptSelection();
    expect(window.getSelection()?.toString() ?? '').toBe('');
    expect(() => clearTranscriptSelection()).not.toThrow();
  });
});

describe('T46 message context-menu zones (Quote message only for prose)', () => {
  it('classifies the user request row and assistant Markdown prose', () => {
    expect(quoteMessageZone(el('user-text'))).toBe('user');
    expect(quoteMessageZone(el('user-bold'))).toBe('user');
    expect(quoteMessageZone(el('p1'))).toBe('assistant');
    expect(quoteMessageZone(el('code1'))).toBe('assistant');
    expect(quoteMessageZone(el('streaming'))).toBe('assistant');
  });

  it('returns none for tool output, reasoning, compaction, notices, actions and outside turns', () => {
    expect(quoteMessageZone(el('tool-output'))).toBe('none');
    expect(quoteMessageZone(el('tool-button'))).toBe('none');
    expect(quoteMessageZone(el('reasoning-text'))).toBe('none');
    expect(quoteMessageZone(el('compaction-text'))).toBe('none');
    expect(quoteMessageZone(el('notice'))).toBe('none');
    expect(quoteMessageZone(el('copy-response'))).toBe('none');
    expect(quoteMessageZone(el('menu-text'))).toBe('none');
    expect(quoteMessageZone(null)).toBe('none');
  });
});

describe('T46 keyboard message-menu trigger (Shift+F10 / ContextMenu key)', () => {
  it('targets the selected message element when a quotable selection exists', () => {
    selectAllOf('p1');
    const trigger = keyboardMessageMenuTrigger(document.body);
    expect(trigger).not.toBeNull();
    expect(trigger?.target.closest('.md-body')).toBe(el('md-body'));
    expect(Number.isFinite(trigger?.x)).toBe(true);
    expect(Number.isFinite(trigger?.y)).toBe(true);

    selectAllOf('user-text');
    const userTrigger = keyboardMessageMenuTrigger(document.body);
    expect(userTrigger?.target.closest('.turn-request-row')).toBeTruthy();
  });

  it('falls back to the focused message container when there is no quotable selection', () => {
    window.getSelection()?.removeAllRanges();
    const trigger = keyboardMessageMenuTrigger(el('copy-code'));
    expect(trigger?.target.closest('.turn-feed')).toBe(el('md-body')?.closest('.turn-feed'));
  });

  it('returns null outside the transcript and ignores selections in inputs', () => {
    window.getSelection()?.removeAllRanges();
    expect(keyboardMessageMenuTrigger(el('menu-text'))).toBeNull();
    expect(keyboardMessageMenuTrigger(document.body)).toBeNull();
    const composer = el<HTMLTextAreaElement>('composer');
    selectText(composer.firstChild!, 0, composer.firstChild!, 5);
    expect(keyboardMessageMenuTrigger(el('menu-text'))).toBeNull();
    // With focus inside a turn the fallback still opens that message's menu.
    expect(keyboardMessageMenuTrigger(el('p1'))?.target.closest('.turn-feed')).toBe(
      el('md-body').closest('.turn-feed'),
    );
  });
});
