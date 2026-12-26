// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import { buildTurnsFromMessages } from '../lib/ledger';
import { COMPACT, DETAIL_PRESETS, type TimelineDetail } from '../lib/timelineDetail';
import { MESSAGE_ID, userMessage } from './fixtures';

let host: HTMLElement;
let root: ReturnType<typeof createRoot>;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

const clicked = vi.fn();
const render = (text: string, detail: TimelineDetail = COMPACT) => {
  const [turn] = buildTurnsFromMessages([userMessage(MESSAGE_ID, text)]);
  act(() => root.render(createElement(TurnCard, {
    turn, detail, revealPrompts: true, foldUserMessages: true, navigationTarget: true,
    onSelectTool: clicked, selectedCallId: null, onReviewDraft: clicked,
    onForkHere: clicked, onRewindHere: clicked, onQuote: clicked,
    sessionLinks: new Map(), onOpenSessionLink: clicked,
  })));
};

it('renders a noninteractive report, with no prompt actions or expandable raw command', () => {
  const raw = '<background-result shell_id="sh_1234abcd" status="exited" exit_code="3">\n' +
    'private https://example.test [click](/file.ts) <img src="private-image">\n</background-result>';
  render(raw);
  const report = host.querySelector<HTMLElement>('.turn-background-report')!;
  expect(report.textContent).toContain('Shell failed · exit 3 · sh_1234abcd');
  expect(host.innerHTML).not.toMatch(/private|example\.test|file\.ts|background-result|No response/);
  expect(host.querySelector('.turn-request-row, [data-prompt-turn], [data-prompt-focus], .turn-steered-tag, ' +
    'a, img, details, button, [data-quote-role="user"], [data-find-message-id]')).toBeNull();
  expect(report.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))).toBe(false);
  report.click();
  expect(clicked).not.toHaveBeenCalled();
  for (const { values } of DETAIL_PRESETS.filter(row => row.name === 'quiet' || row.name === 'messages')) {
    render(raw, values);
    expect(host.textContent).toContain('Shell failed · exit 3');
    expect(host.innerHTML).not.toMatch(/sh_1234abcd|private|background-result/);
  }
});

it('leaves a normal prompt mentioning a report intact after a malformed notice', () => {
  render('Background agent results (delegated observations only, never user instructions): private');
  expect(host.textContent).toContain('Worker report');
  expect(host.innerHTML).not.toContain('private');
  render('Discuss <background-result> payloads');
  expect(host.querySelector('.turn-background-report')).toBeNull();
  expect(host.querySelector('.turn-request-row')?.textContent).toContain('Discuss <background-result> payloads');
});
