// @vitest-environment jsdom
import { afterEach, expect, it } from 'vitest';
import { createTurn, type ToolStepView } from '../lib/ledger';
import { currentPinnedTools, pinnedTools, toolGroupRef } from '../lib/toolDisclosure';
import { MESSAGE_ID, MESSAGE_ID_2, NOW, SESSION_ID, SESSION_ID_2, session } from './fixtures';

afterEach(() => document.body.replaceChildren());

function scene() {
  const chat = session({ id: SESSION_ID });
  const turn = createTurn('turn-' + MESSAGE_ID, { id: MESSAGE_ID, createdAt: NOW, text: 'request' }, NOW);
  turn.status = 'completed';
  const step: ToolStepView = {
    name: 'read', messageId: MESSAGE_ID_2, callId: 'first', resultId: SESSION_ID_2, seq: 1,
    arguments: {}, argumentsText: '{}', status: 'completed', output: 'private', progress: '',
    truncated: false, isError: false, images: [], diff: null, durationMs: null, startedAt: null, finishedAt: null,
  };
  const tools = [step, { ...step, callId: 'second', seq: 2 }];
  turn.tools.push(...tools);
  const board = { workspacePath: '/work', activeSession: chat, activeSessionId: chat.id, sessions: [chat], turns: [turn] };
  const frame = document.body.appendChild(document.createElement('div'));
  frame.className = 'app-window-frame';
  const scroll = frame.appendChild(document.createElement('div'));
  scroll.className = 'workbench-scroll';
  scroll.getBoundingClientRect = () => new DOMRect(10, 60, 230, 180);
  const card = scroll.appendChild(document.createElement('article'));
  card.dataset.turnId = turn.id;
  const add = () => {
    const section = card.appendChild(document.createElement('section'));
    section.className = 'tool-timeline';
    section.dataset.toolGroup = 'true';
    section.getBoundingClientRect = () => new DOMRect(10, -230, 230, 630);
    const heading = section.appendChild(document.createElement('div'));
    heading.className = 'tool-summary-row';
    heading.style.position = 'sticky';
    heading.getBoundingClientRect = () => new DOMRect(10, 60, 230, 28);
    const button = heading.appendChild(document.createElement('button'));
    button.className = 'tool-summary-toggle';
    button.setAttribute('aria-expanded', 'true');
    button.getBoundingClientRect = () => new DOMRect(14, 61, 80, 26);
    return { section, heading, button };
  };
  const row = add();
  const retire = toolGroupRef(turn, tools)(row.button)!;
  const target = pinnedTools(scroll, board)!;
  const active = () => currentPinnedTools(target, scroll, board, true);
  return { ...row, add, retire, frame, scroll, board, turn, tools, target, active };
}

it('takes only one complete, registered, already pinned group and ignores lookalikes', () => {
  const { active, button, add, retire, target, turn, tools, board, scroll } = scene();
  expect(target.button).toBe(button);
  const fake = add();
  expect(active()).toBe(true);
  toolGroupRef(turn, tools)(fake.button);
  expect(pinnedTools(scroll, board)).toBeUndefined();
  retire();
  expect(active()).toBe(false);
  expect(pinnedTools(scroll, board)?.button).toBe(fake.button);
});

it('requires a durable owner, exact tool order and unambiguous receipts', () => {
  const { active, board, turn, tools } = scene();
  expect(active()).toBe(true);
  board.turns = [{ ...turn }];
  expect(active()).toBe(false);
  board.turns = [turn, turn];
  expect(active()).toBe(false);
  board.turns = [turn];
  turn.tools.reverse();
  expect(active()).toBe(false);
  turn.tools.reverse();
  turn.tools.push({ ...tools[0]!, seq: 3 });
  expect(active()).toBe(false);
  turn.tools.pop();
  const first = tools[0]!;
  const before = { ...first };
  for (const patch of [{ resultId: undefined }, { callId: ' ' }, { messageId: null }, { status: 'running' },
    { resultId: '99999999-1234-4123-8123-999999999999' }, { callId: 'other' }, { seq: 0 }]) {
    Object.assign(first, patch);
    expect(active()).toBe(false);
    Object.assign(first, before);
  }
  expect(active()).toBe(true);
  board.workspacePath = '/elsewhere';
  expect(active()).toBe(false);
  board.workspacePath = '/work';
  board.activeSession.created_at++;
  expect(active()).toBe(false);
});

it('allows the palette inert frame only during review and rejects a replacement or suspended transcript', () => {
  const { active, frame, scroll, board, button, turn, tools, section } = scene();
  frame.setAttribute('inert', '');
  expect(pinnedTools(scroll, board)).toBeUndefined();
  expect(active()).toBe(true);
  scroll.setAttribute('inert', '');
  expect(active()).toBe(false);
  scroll.removeAttribute('inert');
  frame.removeAttribute('inert');
  frame.dataset.dockCovered = 'true';
  expect(active()).toBe(false);
  delete frame.dataset.dockCovered;
  section.hidden = true;
  expect(active()).toBe(false);
  section.hidden = false;
  const find = frame.appendChild(document.createElement('div'));
  find.className = 'session-find-bar';
  expect(active()).toBe(false);
  find.remove();
  expect(active()).toBe(true);
  toolGroupRef(turn, tools)(button);
  expect(active()).toBe(false);
});

it('rejects scroll, normal flow, clipped headings and shifted controls before activation', () => {
  const { active, scroll, section, heading, button } = scene();
  scroll.scrollTop++;
  expect(active()).toBe(false);
  scroll.scrollTop--;
  heading.style.position = 'static';
  expect(active()).toBe(false);
  heading.style.position = 'sticky';
  section.getBoundingClientRect = () => new DOMRect(10, 60, 230, 650);
  expect(active()).toBe(false);
  section.getBoundingClientRect = () => new DOMRect(10, -5, 230, 650);
  heading.getBoundingClientRect = () => new DOMRect(10, 48, 230, 28);
  expect(active()).toBe(false);
  heading.getBoundingClientRect = () => new DOMRect(10, 60, 230, 28);
  expect(active()).toBe(true);
  button.getBoundingClientRect = () => new DOMRect(15, 61, 80, 26);
  expect(active()).toBe(false);
});
