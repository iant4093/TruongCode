// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import type { MessagePart } from '../contract';
import { selectedAside } from '../lib/asideSelection';
import { bindTranscriptOwner, resolveQuoteSelection } from '../lib/messageQuotesDom';
import { stateFromSnapshot } from '../lib/workbench';
import {
  assistantMessage, MESSAGE_ID, MESSAGE_ID_2, reasoningPart, SESSION_ID_2,
  snapshot, stepMetaPart, textPart, toolCallPart, userMessage,
} from './fixtures';

afterEach(() => {
  document.getSelection()?.removeAllRanges();
  document.body.replaceChildren();
});

function example(role: 'user' | 'assistant', text: string, source = 'Before ' + text + ' after.', reply?: MessagePart[]) {
  const board = stateFromSnapshot(snapshot({ messages: [
    userMessage(MESSAGE_ID, role === 'user' ? source : 'Question'),
    assistantMessage(MESSAGE_ID_2, reply ?? [textPart(role === 'assistant' ? source : 'Answer')]),
  ] }));
  const turn = board.turns[0];
  const id = role === 'user' ? MESSAGE_ID : MESSAGE_ID_2;
  const article = document.createElement('article');
  article.className = 'turn';
  article.dataset.turnId = turn.id;
  bindTranscriptOwner(article, 'owner', turn);
  const region = document.createElement('div');
  region.className = role === 'user' ? 'turn-bubble' : 'turn-feed';
  region.dataset.quoteRole = role;
  region.dataset.quoteMessageId = id;
  const node = document.createElement('div');
  node.className = role === 'user' ? 'turn-bubble-text' : 'md-body';
  if (role === 'assistant') node.dataset.findMessageId = id;
  node.textContent = text;
  region.append(node);
  article.append(region);
  document.body.append(article);
  const selection = document.getSelection()!;
  selection.setBaseAndExtent(node.firstChild!, text.length, node.firstChild!, 0);
  const quote = resolveQuoteSelection()!;
  return { board, turn, article, region, node, id, quote, selection, read: () => selectedAside(quote, () => board) };
}

it.each(['user', 'assistant'] as const)('retains raw %s text and invalidates the source once its owner changes', role => {
  const text = '  Literal \t "quote" \n🌈  ';
  const { board, article, id, read, turn } = example(role, text);
  const selected = read()!;
  expect(selected.value).toStrictEqual({ message_id: id, role, text });
  expect(Object.isFrozen(selected.value)).toBe(true);
  article.remove();
  expect(read()).toBeUndefined();
  // Once the dialog opens, the same saved row owns the excerpt independently of focus and selection.
  expect(selected.current()).toBe(true);
  board.turns = [turn, { ...turn }];
  expect(selected.current()).toBe(false);
  board.turns = [{ ...turn }];
  expect(selected.current()).toBe(false);
  board.turns = [turn];
  board.workspacePath = '/work/another';
  expect(selected.current()).toBe(false);
  board.workspacePath = '/work/demo';
  board.activeSessionId = SESSION_ID_2;
  expect(selected.current()).toBe(false);
});

it('omits the action when the source is hidden, stale, unsupported or formatted across syntax', () => {
  const { read, article, node } = example('assistant', 'quoted');
  expect(read()).toBeDefined();
  article.hidden = true;
  expect(read()).toBeUndefined();
  article.hidden = false;
  node.dataset.findMessageId = MESSAGE_ID;
  expect(read()).toBeUndefined();
  node.dataset.findMessageId = MESSAGE_ID_2;
  node.className = 'md-streaming';
  expect(read()).toBeUndefined();
  node.className = 'md-body';
  expect(example('assistant', 'oldest sunset', 'The oldest **sunset**.').read()).toBeUndefined();
  const prompt = example('user', 'real');
  prompt.node.classList.add('is-folded');
  expect(prompt.read()).toBeUndefined();
  prompt.node.classList.remove('is-folded');
  prompt.selection.setBaseAndExtent(prompt.node.firstChild!, 3, prompt.node.firstChild!, 0);
  expect(prompt.read()).toBeUndefined();
});

it('requires the literal selected code bytes for a side excerpt independently of quote formatting', () => {
  const text = '\t  emit("two  words")';
  const source = 'A saved paragraph.\n\n~~~python\n' + text + '\n~~~';
  const { board, node, selection } = example('assistant', text, source);
  const code = document.createElement('code');
  code.textContent = text;
  node.replaceChildren(code);
  const read = () => {
    const line = code.firstChild as Text;
    selection.setBaseAndExtent(line, 0, line, line.length);
    const captured = resolveQuoteSelection()!;
    expect(captured.layout).toBe('code');
    return selectedAside(captured, () => board);
  };
  expect(read()?.value.text).toBe(text);
  code.textContent = text.replace('  words', ' words');
  expect(read()).toBeUndefined();
});

it('accepts exactly one assistant text part or a recorded reply without including reasoning or metadata', () => {
  const answer = textPart('Visible answer 👩🏾‍💻');
  const reasoning = reasoningPart('PRIVATE notes', 'PRIVATE signature');
  const step = stepMetaPart();
  for (const parts of [[answer], [answer, step], [reasoning, answer, step], [reasoning, reasoning, answer, step]]) {
    const source = example('assistant', 'answer', undefined, parts);
    expect(source.read()?.value).toStrictEqual({ message_id: MESSAGE_ID_2, role: 'assistant', text: 'answer' });
  }
  const image: MessagePart = { type: 'image', media_type: 'image/png', data: 'iVBORw0KGgo=' };
  const tool = toolCallPart('call', 'read', {});
  for (const parts of [[step, answer], [answer, step, step], [reasoning, answer], [answer, reasoning, step],
    [answer, answer, step], [tool, answer, step], [answer, image, step], [answer, step, image]]) {
    expect(example('assistant', 'answer', undefined, parts).read()).toBeUndefined();
    expect(resolveQuoteSelection()?.text).toBe('answer');
  }
});

it('does not accept saved-looking tool output or live deltas even if their text matches', () => {
  const { board, region, node } = example('assistant', 'saved passage');
  const tool = document.createElement('div');
  tool.className = 'tool-timeline';
  region.append(tool);
  tool.append(node);
  document.getSelection()!.setBaseAndExtent(node.firstChild!, 0, node.firstChild!, 13);
  const quote = resolveQuoteSelection()!;
  expect(selectedAside(quote, () => board)).toBeUndefined();
  const live = example('assistant', 'new text');
  live.turn.status = 'streaming';
  expect(live.read()).toBeUndefined();
  expect(quote.role).toBe('assistant');
});

it('bounds the original UTF-8 bytes and refuses hidden controls, duplicates and non-literal selections', () => {
  expect(example('assistant', '👩🏾‍💻').read()?.value.text).toBe('👩🏾‍💻');
  expect(example('user', 'passage', '👩🏾‍💻 passage').read()?.value.text).toBe('passage');
  expect(example('user', 'passage', 'hidden\u200dword passage').read()).toBeUndefined();
  expect(example('user', '👩\u200d', '👩‍💻').read()).toBeUndefined();
  for (const [part, source] of [['👩', '👩🏾‍💻'], ['💻', '👩🏾‍💻'], ['a', 'a\u0301'], ['🇨', '🇨🇦']]) {
    expect(example('user', part, source).read()).toBeUndefined();
  }
  expect(example('user', '🌈'.repeat(512)).read()?.value.text).toBe('🌈'.repeat(512));
  for (const text of ['🌈'.repeat(513), '\u202evisible', '\udfff']) {
    expect(example('user', text).read()).toBeUndefined();
  }
  expect(example('assistant', 'repeated', 'repeated repeated').read()).toBeUndefined();
  expect(example('user', 'aaa', 'aaaa').read()).toBeUndefined();
  expect(example('user', 'foreign words', 'A different prompt').read()).toBeUndefined();
});
