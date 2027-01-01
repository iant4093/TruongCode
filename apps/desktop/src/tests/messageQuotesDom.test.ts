// @vitest-environment jsdom
// T46 DOM-level tests: resolving transcript selections to quote drafts (role,
// turn/message anchor, normalization), refusing inputs/buttons/menus/cross-
// message selections, classifying message-menu zones, keyboard message-menu
// targets, and clearing the selection.

import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { buildTurnsFromMessages } from '../lib/ledger';
import { MESSAGE_ID, userMessage } from './fixtures';
import {
  bindTranscriptOwner,
  clearTranscriptSelection,
  currentTranscriptSelection,
  extractReviewDiffSelectionText,
  keyboardMessageMenuTrigger,
  quoteMessageZone,
  resolveQuoteAnchor,
  resolveQuoteSelection,
  resolveReviewQuoteSelection,
  splitReviewSelectionText,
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
          <div class="md-body" id="md-body" data-find-message-id="assistant-2">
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
  it.each([undefined, '', 'assistant-1'])('keeps a live quote without a held source for body id %s', id => {
    const body = el('md-body');
    if (id === undefined) delete body.dataset.findMessageId;
    else body.dataset.findMessageId = id;
    const quote = resolveQuoteSelection(selectAllOf('p1'))!;
    expect(quote).toMatchObject({ role: 'assistant', messageId: null, text: 'Assistant first paragraph.' });
    expect(currentTranscriptSelection(quote)?.raw).toBe(quote.text);
    body.dataset.findMessageId = 'assistant-2';
    expect(currentTranscriptSelection(quote)).toBeUndefined();
    expect(resolveQuoteSelection()?.messageId).toBe('assistant-2');
  });

  it('requires one direct source for a selection even when earlier messages or tools repeat the words', () => {
    const body = el('md-body');
    const earlier = body.cloneNode(false) as HTMLElement;
    earlier.removeAttribute('id');
    earlier.textContent = el('p1').textContent;
    earlier.dataset.findMessageId = 'assistant-1';
    body.before(earlier);
    const start = earlier.firstChild!;
    expect(resolveQuoteSelection(selectText(start, 0, start, 9))?.messageId).toBeNull();
    expect(resolveQuoteSelection(selectText(start, 0, el('p1').firstChild!, 9))?.messageId).toBeNull();
    expect(resolveQuoteSelection(selectAllOf('p1'))?.messageId).toBe('assistant-2');
    for (const id of ['tool-output', 'reasoning-text', 'compaction-text']) {
      const item = el(id);
      item.textContent = earlier.textContent;
      item.closest<HTMLElement>('.md-body')?.setAttribute('data-find-message-id', 'assistant-2');
      expect(resolveQuoteSelection(selectAllOf(id))).toMatchObject({ text: item.textContent, messageId: null });
    }
  });

  it('retires a selected reply after replacing its body around unchanged text nodes', () => {
    const body = el('md-body');
    const captured = resolveQuoteSelection(selectAllOf('p1'))!;
    const replacement = body.cloneNode(false);
    body.replaceWith(replacement);
    while (body.firstChild) replacement.appendChild(body.firstChild);
    expect(resolveQuoteSelection(selectAllOf('p1'))).toEqual(captured);
    expect(currentTranscriptSelection(captured)).toBeUndefined();
  });

  it('keeps layout only inside a single reply code element, including backward selections across syntax spans', () => {
    const code = el('code1');
    const body = el('md-body');
    code.innerHTML = '<span>before:\n\t</span><span>  emit("two  words")</span><span>\nafter</span>';
    const first = code.firstChild!.firstChild!;
    const last = code.children[1].firstChild!;
    const selection = document.getSelection()!;
    selection.setBaseAndExtent(last, last.textContent!.length, first, 'before:\n'.length);
    const captured = resolveQuoteSelection(selection)!;
    expect(captured).toMatchObject({
      role: 'assistant', messageId: 'assistant-2', layout: 'code', text: '\t  emit("two  words")',
    });
    expect(currentTranscriptSelection(captured)?.raw).toBe(captured.text);
    code.hidden = true;
    expect(currentTranscriptSelection(captured)).toBeUndefined();
    code.hidden = false;
    body.dataset.findMessageId = 'earlier';
    expect(currentTranscriptSelection(captured)).toBeUndefined();
    expect(resolveQuoteSelection()).toMatchObject({ layout: 'code', messageId: null, text: captured.text });
    const inline = body.appendChild(document.createElement('code'));
    inline.textContent = 'item  name';
    expect(resolveQuoteSelection(selectText(first, 0, inline.firstChild!, 4))?.layout).toBeUndefined();
    expect(resolveQuoteSelection(selectText(el('p1').firstChild!, 0, last, 7))?.layout).toBeUndefined();
    expect(resolveQuoteSelection(selectText(inline.firstChild!, 0, inline.firstChild!, 10))?.text).toBe('item  name');
  });

  it('recognizes immediately adjacent WebKit carets only when no prose is included', () => {
    const paragraph = el('p1');
    paragraph.innerHTML = 'Try <code>alpha  deep</code> next';
    const from = paragraph.firstChild as Text, to = paragraph.lastChild as Text;
    const code = paragraph.querySelector('code')!;
    const selection = selectText(from, from.length, to, 0);
    const exact = resolveQuoteSelection(selection)!;
    expect(exact).toMatchObject({ layout: 'code', text: 'alpha  deep' });
    code.hidden = true;
    expect(currentTranscriptSelection(exact)).toBeUndefined();
    code.hidden = false;
    selection.setBaseAndExtent(code.firstChild!, 11, from, from.length);
    expect(resolveQuoteSelection()?.text).toBe('alpha  deep');
    expect(resolveQuoteSelection(selectText(from, from.length - 1, to, 0))?.layout).toBeUndefined();
    expect(resolveQuoteSelection(selectText(from, from.length, to, 1))?.layout).toBeUndefined();
  });

  it('does not borrow the final reply id for code in an expanded earlier progress reply', () => {
    const body = el('md-body');
    const progress = body.parentElement!.appendChild(document.createElement('details'));
    progress.className = 'turn-progress-message';
    progress.open = true;
    progress.append(body);
    el('code1').textContent = '\t  echo  hello';
    const earlier = resolveQuoteSelection(selectAllOf('code1'))!;
    expect(earlier).toMatchObject({ layout: 'code', messageId: null, text: '\t  echo  hello' });
    progress.open = false;
    expect(currentTranscriptSelection(earlier)).toBeUndefined();
    const other = el('compaction-text').appendChild(document.createElement('code'));
    other.textContent = '  do  this';
    const selected = resolveQuoteSelection(selectText(other.firstChild!, 0, other.firstChild!, 10))!;
    expect(selected.layout).toBeUndefined();
    expect(selected.text).toBe('do this');
  });

  it('retains unchanged streaming text across deltas but not across owner or persisted source replacement', () => {
    const original = buildTurnsFromMessages([userMessage(MESSAGE_ID, 'User message')])[0]!;
    const turn = { ...original, status: 'streaming' as const };
    const article = el('streaming').closest<HTMLElement>('.turn')!;
    bindTranscriptOwner(article, 'first', turn);
    const selected = resolveQuoteSelection(selectAllOf('streaming', 0, 9))!;
    (el('streaming').firstChild as Text).appendData(' more');
    bindTranscriptOwner(article, 'first', { ...turn, blocks: [...turn.blocks] });
    expect(currentTranscriptSelection(selected)?.raw).toBe('Streaming');
    bindTranscriptOwner(article, 'second', turn);
    expect(currentTranscriptSelection(selected)).toBeUndefined();
    bindTranscriptOwner(article, 'first', { ...turn, request: { ...turn.request! } });
    expect(currentTranscriptSelection(selected)).toBeUndefined();
    bindTranscriptOwner(article, 'first', original);
    expect(currentTranscriptSelection(selected)).toBeUndefined();
  });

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

// ---------------------------------------------------------------------------
// T49 Review diff selection resolution
// ---------------------------------------------------------------------------

const REVIEW_FIXTURE = `
<div class="review-slot is-open" id="review-slot">
  <aside class="review-drawer">
    <header class="review-heading">
      <div class="review-heading-title">
        <span class="review-title" id="review-title">Review</span>
      </div>
      <div class="review-heading-actions">
        <button type="button" id="review-quote-action">Quote</button>
      </div>
    </header>
    <div class="review-body">
      <div class="review-groups">
        <button type="button" class="review-row" id="review-row">
          <span class="review-row-path" id="review-row-path">src/app.ts</span>
        </button>
      </div>
      <div class="review-diff-pane" data-review-diff data-review-path="src/app.ts" id="review-pane" tabindex="0">
        <div class="review-diff-head">
          <span class="review-diff-path" id="review-diff-path">src/app.ts</span>
        </div>
        <div class="review-diff">
          <div class="diff-view">
            <section class="diff-file">
              <div class="diff-hunk">
                <div class="diff-hunk-head" id="hunk-head">@@ -1,4 +1,5 @@ function run()</div>
                <div class="diff-lines" id="diff-lines">
                  <div class="diff-line diff-line-context" id="line-1">
                    <span class="diff-ln" id="ln-1">1</span><span class="diff-ln">1</span><span class="diff-sign" id="sign-1"> </span><span class="diff-text" id="dt1">  const total = 1;</span>
                  </div>
                  <div class="diff-line diff-line-remove" id="line-2">
                    <span class="diff-ln">2</span><span class="diff-ln"></span><span class="diff-sign">-</span><span class="diff-text" id="dt2">  return total;</span>
                  </div>
                  <div class="diff-line diff-line-add" id="line-3">
                    <span class="diff-ln"></span><span class="diff-ln">2</span><span class="diff-sign">+</span><span class="diff-text" id="dt3">  return total + 1;</span>
                  </div>
                  <div class="diff-line" id="line-empty">
                    <span class="diff-ln">3</span><span class="diff-ln">3</span><span class="diff-sign"> </span><span class="diff-text" id="dt-empty">   </span>
                  </div>
                  <div class="diff-nonl" id="nonl">\\ No newline at end of file</div>
                </div>
              </div>
            </section>
          </div>
        </div>
      </div>
    </div>
  </aside>
</div>
<div class="terminal-panel" id="review-terminal">
  <div class="terminal-xterm" id="terminal-xterm">$ npm test
PASS  src/app.test.ts</div>
</div>
`;

function textLength(id: string): number {
  return (el(id).textContent ?? '').length;
}

describe('Split review selection resolution', () => {
  it('collects only the selected side’s code and partial token endpoints, preserving raw blanks for Copy', () => {
    document.body.insertAdjacentHTML('beforeend', REVIEW_FIXTURE);
    const view = el('review-pane').querySelector<HTMLElement>('.diff-view')!;
    view.dataset.reviewLayout = 'split';
    const lines = view.querySelector('.diff-lines')!;
    lines.innerHTML = `
      <span class="diff-text" data-review-column="old">old</span>
      <span class="diff-text" data-review-column="new"><span id="first-token">  ☕é</span><span>\t </span></span>
      <span class="diff-text" data-review-column="old" id="opposite">removed</span>
      <button>Comment</button><div data-review-comment-ui>Private note</div>
      <span class="diff-text" data-review-column="new" data-review-blank> </span>
      <span class="diff-text" data-review-column="new"><span id="last-token">  変更,😊</span></span>`;
    const selection = selectText(el('first-token').firstChild!, 1, el('last-token').firstChild!, 4);
    expect(splitReviewSelectionText(selection.getRangeAt(0))).toBe(' ☕é\t \n\n  変更');
    expect(resolveReviewQuoteSelection(selection)?.text).toBe(' ☕é\n\n  変更');
    const single = selectText(el('last-token').firstChild!, 2, el('last-token').firstChild!, 7);
    expect(splitReviewSelectionText(single.getRangeAt(0))).toBe('変更,😊');
    const crossed = selectText(el('opposite').firstChild!, 0, el('last-token').firstChild!, 7);
    expect(splitReviewSelectionText(crossed.getRangeAt(0))).toBe('');
    expect(resolveReviewQuoteSelection(crossed)).toBeNull();
  });
});

describe('T49 Review diff selection resolution', () => {
  beforeEach(() => {
    document.body.insertAdjacentHTML('beforeend', REVIEW_FIXTURE);
  });

  it('resolves a multi-line diff selection to Review + path, keeping indentation and joining lines', () => {
    const selection = selectText(
      el('dt1').firstChild!,
      0,
      el('dt2').firstChild!,
      textLength('dt2'),
    );
    const quote = resolveReviewQuoteSelection(selection);
    expect(quote).not.toBeNull();
    expect(quote).toMatchObject({
      role: 'review',
      detail: 'src/app.ts',
      turnId: '',
      messageId: null,
      text: '  const total = 1;\n  return total;',
    });
    // jsdom has no layout: the floating button simply won't place a rect.
    expect(quote?.rect).toBeNull();
  });

  it('joins selected context/removed/added lines in order without line numbers or +/− gutter signs', () => {
    const selection = selectText(
      el('dt1').firstChild!,
      0,
      el('dt3').firstChild!,
      textLength('dt3'),
    );
    const quote = resolveReviewQuoteSelection(selection);
    expect(quote?.text).toBe(
      '  const total = 1;\n  return total;\n  return total + 1;',
    );
    // Only the diff text (never "1 1", "-", "+" gutter columns) is quoted.
    expect(quote?.text).not.toMatch(/^1/);
    expect(quote?.text).not.toMatch(/\n-\s/);
  });

  it('supports partial single-line selections (the cloned range is a bare text node)', () => {
    const single = selectText(el('dt3').firstChild!, 2, el('dt3').firstChild!, 14);
    const quote = resolveReviewQuoteSelection(single);
    expect(quote?.text).toBe('return total');
    expect(quote?.detail).toBe('src/app.ts');
    // Leading indentation survives a partial first-line selection.
    const indented = selectText(el('dt1').firstChild!, 0, el('dt1').firstChild!, 10);
    expect(resolveReviewQuoteSelection(indented)?.text).toBe('  const to');
  });

  it('includes hunk headers and the no-newline marker as their own lines when selected', () => {
    const withHunk = selectText(
      el('hunk-head').firstChild!,
      0,
      el('dt1').firstChild!,
      textLength('dt1'),
    );
    expect(resolveReviewQuoteSelection(withHunk)?.text).toBe(
      '@@ -1,4 +1,5 @@ function run()\n  const total = 1;',
    );
    const withNonl = selectText(
      el('dt3').firstChild!,
      0,
      el('nonl').firstChild!,
      textLength('nonl'),
    );
    // The selected range spans the blank diff line between them, so the quote
    // keeps that blank line (every selected line stays represented).
    expect(resolveReviewQuoteSelection(withNonl)?.text).toBe(
      '  return total + 1;\n\n\\ No newline at end of file',
    );
  });

  it('allows extracting the selected text directly from a diff range', () => {
    const selection = selectText(
      el('dt1').firstChild!,
      0,
      el('dt2').firstChild!,
      textLength('dt2'),
    );
    expect(extractReviewDiffSelectionText(selection.getRangeAt(0))).toBe(
      '  const total = 1;\n  return total;',
    );
  });

  it('drops an empty file path detail (plain Review) and refuses blank selections', () => {
    selectText(el('dt1').firstChild!, 0, el('dt2').firstChild!, textLength('dt2'));
    el('review-pane').removeAttribute('data-review-path');
    const quote = resolveReviewQuoteSelection();
    expect(quote).toMatchObject({ role: 'review', text: '  const total = 1;\n  return total;' });
    expect(quote?.detail).toBeUndefined();
    expect('detail' in (quote ?? {})).toBe(false);

    const blank = selectText(el('dt-empty').firstChild!, 0, el('dt-empty').firstChild!, 3);
    expect(resolveReviewQuoteSelection(blank)).toBeNull();
    window.getSelection()?.removeAllRanges();
    expect(resolveReviewQuoteSelection()).toBeNull();
    const collapsed = selectText(el('dt1').firstChild!, 2, el('dt1').firstChild!, 2);
    expect(collapsed.isCollapsed).toBe(true);
    expect(resolveReviewQuoteSelection(collapsed)).toBeNull();
  });

  it('refuses review chrome, transcript, composer and terminal selections', () => {
    expect(resolveReviewQuoteSelection(selectAllOf('review-title'))).toBeNull();
    expect(resolveReviewQuoteSelection(selectAllOf('review-row-path'))).toBeNull();
    expect(resolveReviewQuoteSelection(selectAllOf('review-diff-path'))).toBeNull();
    expect(resolveReviewQuoteSelection(selectAllOf('review-quote-action'))).toBeNull();
    expect(resolveReviewQuoteSelection(selectAllOf('p1'))).toBeNull();
    expect(resolveReviewQuoteSelection(selectAllOf('terminal-xterm'))).toBeNull();
    // A selection crossing from diff text into the sticky path header is refused.
    const crossing = selectText(
      el('dt1').firstChild!,
      0,
      el('review-diff-path').firstChild!,
      textLength('review-diff-path'),
    );
    expect(resolveReviewQuoteSelection(crossing)).toBeNull();
    // Transcript resolver still refuses review diff + terminal selections.
    expect(resolveQuoteSelection(selectAllOf('dt1'))).toBeNull();
    expect(resolveQuoteSelection(selectAllOf('terminal-xterm'))).toBeNull();
  });

  it('refuses selections that only touch line-number / sign gutter spans', () => {
    const number = selectText(el('ln-1').firstChild!, 0, el('ln-1').firstChild!, 1);
    expect(number.toString()).toBe('1');
    expect(resolveReviewQuoteSelection(number)).toBeNull();
    const sign = selectText(el('sign-1').firstChild!, 0, el('sign-1').firstChild!, 1);
    expect(resolveReviewQuoteSelection(sign)).toBeNull();
  });

  it('refuses a selection spanning two diff panes', () => {
    const otherPane = document.createElement('div');
    otherPane.className = 'review-diff-pane';
    otherPane.setAttribute('data-review-diff', '');
    otherPane.setAttribute('data-review-path', 'src/other.ts');
    otherPane.innerHTML =
      '<div class="review-diff"><div class="diff-view"><div class="diff-lines">' +
      '<div class="diff-line diff-line-add"><span class="diff-ln"></span><span class="diff-ln">1</span>' +
      '<span class="diff-sign">+</span><span class="diff-text" id="dt-other">const other = 2;</span></div>' +
      '</div></div></div>';
    el('review-pane').parentElement?.appendChild(otherPane);
    const selection = selectText(
      el('dt1').firstChild!,
      0,
      el('dt-other').firstChild!,
      textLength('dt-other'),
    );
    expect(resolveReviewQuoteSelection(selection)).toBeNull();
    // A standalone selection in the second pane resolves with its own path.
    expect(resolveReviewQuoteSelection(selectAllOf('dt-other'))).toMatchObject({
      role: 'review',
      detail: 'src/other.ts',
      text: 'const other = 2;',
    });
  });

  it('drops a stale selection once its diff pane is unmounted (file switch)', () => {
    const selection = selectText(
      el('dt1').firstChild!,
      0,
      el('dt2').firstChild!,
      textLength('dt2'),
    );
    expect(resolveReviewQuoteSelection(selection)).not.toBeNull();
    el('review-pane').remove();
    expect(resolveReviewQuoteSelection(selection)).toBeNull();
  });

  it('resolves a selection in a raw (unparsed) diff <pre> too', () => {
    const rawPane = document.createElement('div');
    rawPane.className = 'review-diff-pane';
    rawPane.setAttribute('data-review-diff', '');
    rawPane.setAttribute('data-review-path', 'notes.txt');
    rawPane.innerHTML = '<pre class="diff-raw mono" id="raw-diff">first raw line\nsecond raw line</pre>';
    el('review-pane').parentElement?.appendChild(rawPane);
    const textNode = el('raw-diff').firstChild!;
    const selection = selectText(textNode, 0, textNode, textLength('raw-diff'));
    expect(resolveReviewQuoteSelection(selection)).toMatchObject({
      role: 'review',
      detail: 'notes.txt',
      text: 'first raw line\nsecond raw line',
    });
  });
});
