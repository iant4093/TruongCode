// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import { PREFS_STORAGE_KEY } from '../lib/preferences';
import type { AgentEvent, WorkspaceSnapshot } from '../contract';
import { assistantMessage, compactionPart, model, session, snapshot, stepMetaPart, textPart, userMessage,
  SESSION_ID, SESSION_ID_2, MESSAGE_ID, MESSAGE_ID_2 } from './fixtures';

const bridge = vi.hoisted(() => ({
  invoke: vi.fn(),
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: bridge.invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;
const originalScroll = Element.prototype.scrollIntoView;
beforeEach(() => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  Element.prototype.scrollIntoView = vi.fn();
  window.localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  bridge.event = null;
});
afterEach(() => {
  act(() => root.unmount());
  Element.prototype.scrollIntoView = originalScroll;
  container.remove();
  window.localStorage.clear();
  vi.unstubAllGlobals();
});

const route = model({ cache_in_input: false, context_window: 1000 });
async function mount(changes: Partial<WorkspaceSnapshot> = {}) {
  const initial = snapshot({
    models: [route],
    messages: [userMessage('q', 'prompt'), assistantMessage('a', [textPart('reply'), stepMetaPart()])],
    context_policy: { model_id: route.id, trigger_tokens: 640, working_window: 800 },
    ...changes,
  });
  bridge.invoke.mockReset().mockImplementation(async (command: string) => {
    switch (command) {
      case 'bootstrap': return initial;
      case 'get_home_overview': return { workspace_path: initial.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands: [], skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      case 'compact_now': return false;
      default: throw new Error('Unexpected command ' + command);
    }
  });
  await act(async () => root.render(createElement(App)));
}
const button = () => container.querySelector<HTMLButtonElement>('button.context-meter')!;
const dialog = () => container.querySelector<HTMLElement>('.context-usage-dialog');
const click = (node: HTMLElement) => act(async () => node.click());

it('shows the live session figures and keeps manual summarization a separate explicit action', async () => {
  await mount();
  expect(button().getAttribute('aria-label')).toContain('13% of context used');
  expect(button().getAttribute('aria-label')).toContain('135 session tokens');
  await click(button());
  expect(dialog()?.textContent).toContain('135 of 1,000');
  expect(dialog()?.textContent).toContain('640 tokens');
  expect(dialog()?.textContent).toContain('800-token working window');
  expect(dialog()?.textContent).toContain('Cache writes5');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Close usage details');
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    await new Promise<void>((done) => requestAnimationFrame(() => done()));
  });
  expect(dialog()).toBeNull();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'compact_now')).toBe(false);
  await click(button());
  await click(dialog()!.querySelector<HTMLButtonElement>('footer button')!);
  expect(bridge.invoke.mock.calls.filter(([name]) => name === 'compact_now')).toHaveLength(1);
  expect(bridge.invoke).toHaveBeenCalledWith('compact_now', { target: {
    chat: { session_id: SESSION_ID, workspace: snapshot().workspace_path, agent: 'build', model: route.id },
    created_at: session().created_at, session_model: session().model_id, mode: 'build',
  } });
  expect(dialog()).toBeNull();
});

it('binds a summary to both the effective route and the underlying chat model', async () => {
  const base = session({ model_id: 'underlying-model', created_at: session().created_at - 501 });
  await mount({ session: base, sessions: [base] });
  await click(button());
  await click(dialog()!.querySelector<HTMLButtonElement>('footer button')!);
  expect(bridge.invoke).toHaveBeenCalledWith('compact_now', { target: {
    chat: { session_id: base.id, workspace: snapshot().workspace_path, agent: 'build', model: route.id },
    created_at: base.created_at, session_model: base.model_id, mode: 'build',
  } });
});

it('keeps workers read-only and manually configured compaction distinct from unknown', async () => {
  await mount({
    session: session({ parent_id: SESSION_ID_2 }), sessions: [session({ parent_id: SESSION_ID_2 })],
    context_policy: { model_id: route.id, trigger_tokens: null, working_window: null },
  });
  await click(button());
  expect(dialog()?.textContent).toContain('Automatic compaction is off');
  expect(dialog()?.textContent).not.toContain('Compact now');
});

it('resets the ring on compaction, ignoring hidden events and restoring from the next model step', async () => {
  await mount({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
  const compact = { type: 'context_compacted' as const, session_id: SESSION_ID,
    compacted_up_to_message_id: 'q', summary: 'done' };
  await act(async () => bridge.event?.({ payload: { ...compact, session_id: SESSION_ID_2 } }));
  expect(button().getAttribute('aria-label')).toContain('13%');
  await act(async () => bridge.event?.({ payload: compact }));
  expect(button().getAttribute('aria-label')).toContain('Context compacted');
  await act(async () => bridge.event?.({ payload: {
    type: 'step_finished', step: 2, model_id: route.id, session_id: SESSION_ID, message_id: 'new',
    usage: { input_tokens: 220, output_tokens: 50, cache_read_tokens: 30, cache_write_tokens: 0 },
    cost_usd: 0.05,
  } }));
  expect(button().getAttribute('aria-label')).toContain('30%');
  await click(button());
  expect(dialog()?.textContent).not.toContain('Compact now');
});

const pressed = (key: string, more: KeyboardEventInit = {}) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, bubbles: true, cancelable: true, ...more,
  }));
});
const frame = () => act(async () => { await new Promise<void>((done) => requestAnimationFrame(() => done())); });
const named = (name: string) => [...dialog()!.querySelectorAll('button')].find((row) => row.textContent === name)!;
const chart = () => dialog()!.querySelector<HTMLElement>('[role="slider"]')!;
const pulse = (payload: AgentEvent) => act(async () => bridge.event?.({ payload }));
const inspect = async () => {
  await click(button());
  await click(named('Step history'));
};

it('keeps step usage on the shared context and the host working window separate from the prompt cap', async () => {
  const bounded = { ...route, context_window: 400_000, max_input: 272_000, max_output: 128_000 };
  await mount({
    models: [bounded],
    context_policy: { model_id: route.id, working_window: 260_000, trigger_tokens: 208_000 },
  });
  await click(button());
  expect(dialog()?.querySelector('progress')?.max).toBe(400_000);
  expect(dialog()?.textContent).toContain('135 of 400,000 tokens');
  expect(dialog()?.textContent).toContain('Input limit 272,000 tokens · Output limit 128,000 tokens');
  expect(dialog()?.textContent).toContain('Automatic compaction starts at 208,000 tokens in a 260,000-token working window');
  await click(named('Step history'));
  expect(dialog()?.textContent).toContain('Catalog context limit400,000Input limit272,000Output limit128,000');
  expect(dialog()?.textContent).toContain('Reported input100');
});

it('labels unpriced steps in the meter, chart and overview without presenting a zero-dollar estimate', async () => {
  await mount({ messages: [userMessage('prompt', 'Inspect'), assistantMessage('first', [stepMetaPart({ cost_usd: 0 })])] });
  expect(button().textContent).toContain('Unpriced');
  expect(button().getAttribute('aria-label')).toContain('No price reported');
  expect(button().title).toContain('1 step without a reported price');
  expect(button().title).not.toContain('incomplete token counts');
  await click(button());
  expect(dialog()!.textContent).toContain('Estimated chat costUnpriced');
  expect(dialog()!.textContent).not.toMatch(/\$0\.00|free/i);
  await click(named('Step history'));
  expect(chart().getAttribute('aria-valuetext')).toContain('No price reported');
  expect(chart().querySelector('span')?.title).toContain('No price reported');
  expect(dialog()!.textContent).toContain('Estimated step costUnpriced');
  await click(named('Overview'));
  expect(document.activeElement).toBe(named('Step history'));
});

it('shows a tiny positive amount as a partial subtotal, even after chart eviction', async () => {
  const rows = Array.from({ length: 98 }, (_, i) =>
    assistantMessage('step-' + i, [stepMetaPart({ cost_usd: i ? 0.0000001 : 0 })]));
  await mount({ messages: [userMessage('prompt', 'Inspect'), ...rows] });
  expect(button().textContent).toContain('<$0.0001 partial');
  expect(button().getAttribute('aria-label')).toContain('Partial estimate, <$0.0001 recorded');
  await click(button());
  expect(dialog()!.textContent).toContain('Partial cost estimate<$0.0001');
  expect(dialog()!.textContent).toContain('1 step without a reported price');
  expect(dialog()!.textContent).toContain('latest 96 entries');
  await click(named('Step history'));
  await pressed('Home');
  expect(chart().getAttribute('aria-valuemin')).toBe('3');
  expect(chart().getAttribute('aria-valuetext')).toContain('Estimated cost <$0.0001');
  expect(dialog()!.textContent).toContain('Estimated step cost<$0.0001');
  expect(dialog()!.textContent).not.toContain('Partial cost');
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'compact_now' || cmd === 'send_prompt')).toBe(false);
});

it('explains missing token counts and uncertain cache totals separately from a fully reported price', async () => {
  await mount({ messages: [
    userMessage('q', 'Inspect'),
    assistantMessage('old', [stepMetaPart({ model_id: 'PRIVATE-retired', cost_usd: 0.125 })]),
    assistantMessage('absent', [stepMetaPart({ input_tokens: 0, output_tokens: 0,
      cache_read_tokens: 0, cache_write_tokens: 0, cost_usd: 0.125 })]),
    assistantMessage('latest', [stepMetaPart({ cost_usd: 0.25 })]),
  ] });
  expect(button().textContent).toContain('255 recorded');
  expect(button().getAttribute('aria-label')).toContain('255 session tokens recorded');
  expect(button().title).toContain('1 response has incomplete token counts.');
  expect(button().title).toContain('Totals exclude cache counts');
  expect(button().title).toContain('$0.5000 estimated chat cost');
  expect(button().title).not.toMatch(/PRIVATE|Partial estimate/);
  await click(button());
  const text = dialog()!.textContent;
  expect(text).toContain('135 of 1,000 tokens at the last model step · 865 left');
  expect(text).toContain('Recorded tokens255');
  expect(text).toContain('Recorded input215');
  expect(text).toContain('Estimated chat cost$0.5000');
  expect(text).toContain('1 response has incomplete token counts.');
  expect(text).toContain('Totals exclude cache counts');
  expect(text).not.toContain('PRIVATE');
});

it('explains why an unspecified cache policy cannot give an exact context reading', async () => {
  await mount({ models: [{ ...route, cache_in_input: undefined }] });
  expect(button().getAttribute('aria-label')).toContain('Context usage is uncertain');
  expect(button().title).toContain('120 session tokens recorded');
  await click(button());
  expect(dialog()!.querySelector('progress')).toBeNull();
  expect(dialog()!.textContent).toContain('input may include cached tokens');
  expect(dialog()!.textContent).toContain('Totals exclude cache counts');
});

it.each([0, 20])('keeps a paid reply with no input and %i output tokens out of the context meter', async output => {
  await mount({ messages: [userMessage('q', 'Inspect'), assistantMessage('partial', [
    stepMetaPart({ input_tokens: 0, output_tokens: output, cache_read_tokens: 0, cache_write_tokens: 0, cost_usd: 0.25 }),
  ])] });
  expect(button().title).toContain('Context usage has not been reported');
  expect(button().title).toContain(output + ' session tokens recorded');
  expect(button().textContent).toContain(output ? '20 recorded' : '—');
  await click(button());
  expect(dialog()!.querySelector('progress')).toBeNull();
  expect(dialog()!.textContent).not.toContain('Compact now');
  expect(dialog()!.textContent).toContain(output ? 'Recorded tokens20' : 'Recorded tokensUnavailable');
  expect(dialog()!.textContent).toContain('Estimated chat cost$0.2500');
});

it.each([
  [999, '99% of context used', '1 left'],
  [1000, '100% of context used', '0 left'],
  [1001, '1 token over the context limit', ''],
  [1100, '100 tokens over the context limit', ''],
] as const)('distinguishes the model limit from overage at %i tokens', async (input, label, left) => {
  await mount({ messages: [userMessage('q', 'Inspect'), assistantMessage('reply', [
    stepMetaPart({ input_tokens: input, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 }),
  ])] });
  expect(button().getAttribute('aria-label')).toContain(label);
  await click(button());
  expect(dialog()!.textContent).toContain(label);
  const capacity = dialog()!.querySelector('.context-capacity')!;
  expect(capacity.querySelector('progress')?.value).toBe(Math.min(input, 1000));
  if (left) expect(capacity.textContent).toContain(left);
  else expect(capacity.textContent).not.toContain(' left');
});

it('distinguishes missing data and invalid amounts from unpriced activity', async () => {
  await mount({ messages: [
    userMessage('prompt', 'Inspect'), assistantMessage('no-cost', [textPart('PRIVATE')]),
    assistantMessage('bad', [stepMetaPart({ cost_usd: -0.1 })]), assistantMessage('valid', [stepMetaPart({ cost_usd: 1 })]),
  ] });
  expect(button().title).toContain('Cost unavailable');
  expect(button().title).toContain('1 response has no cost report');
  expect(button().title).not.toContain('Unpriced');
  await click(button());
  expect(dialog()!.textContent).toContain('Estimated chat costUnavailable');
  expect(dialog()!.textContent).toContain('A reported cost was invalid');
  expect(dialog()!.textContent).not.toMatch(/PRIVATE|\$0.90/);
  await click(named('Step history'));
  expect(dialog()!.textContent).toContain('Estimated step cost$1.00');
  await pressed('ArrowLeft');
  expect(chart().getAttribute('aria-valuetext')).toContain('Cost unavailable');
  expect(dialog()!.textContent).toContain('Estimated step costUnavailable');
  await pressed('Home');
  expect(chart().getAttribute('aria-valuetext')).toContain('Usage unavailable');
});

async function compactionMenu(busy = false) {
  await mount({ busy, running_session_id: busy ? SESSION_ID : null, running_session_ids: busy ? [SESSION_ID] : [],
    messages: [
      userMessage('q', 'PRIVATE question'),
      { ...userMessage('s', ''), parts: [compactionPart('PRIVATE summary')] },
      assistantMessage('a', [textPart('PRIVATE response'), stepMetaPart()]),
    ] });
  const editor = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  const scroller = container.querySelector<HTMLElement>('.workbench-scroll')!;
  const details = container.querySelector<HTMLDetailsElement>('.compaction-block')!;
  const header = details.querySelector('summary')!;
  const option = () => container.querySelector<HTMLElement>('.palette-command-row[aria-label="Toggle compaction summary"]');
  const search = (value: string) => act(async () => {
    const input = container.querySelector<HTMLInputElement>('.palette-search-input')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  const open = async () => {
    editor.focus();
    await pressed('k', { code: 'KeyK', ctrlKey: true, shiftKey: true });
    await search('compaction');
    expect(container.querySelector('.palette-panel')!.innerHTML).not.toContain('PRIVATE');
  };
  scroller.getBoundingClientRect = () => new DOMRect(40, 50, 300, 200);
  header.getBoundingClientRect = () => new DOMRect(60, 85, 180, 30);
  return { editor, open, option, scroller, details, search, header };
}

it('toggles just the visible disclosure via Enter and click, preserving focus and making no requests', async () => {
  const { editor, open, option, details, header } = await compactionMenu();
  const before = bridge.invoke.mock.calls.length;
  await open();
  expect(option()?.getAttribute('aria-selected')).toBe('true');
  await pressed('Enter', { isComposing: true });
  await pressed('Enter', { repeat: true });
  expect(details.open).toBe(false);
  await pressed('Enter');
  await frame();
  expect(details.open).toBe(true);
  expect(document.activeElement).toBe(editor);
  await open();
  expect(option()?.textContent).toContain('Hide the last visible summary');
  await click(option()!);
  await frame();
  expect(details.open).toBe(false);
  expect(document.activeElement).toBe(editor);
  header.getBoundingClientRect = () => new DOMRect(60, 270, 180, 30);
  await open();
  expect(option()).toBeNull();
  expect(bridge.invoke.mock.calls.slice(before).map(([name]) => name)).not.toEqual(
    expect.arrayContaining(['compact_now']));
  expect(bridge.invoke.mock.calls.slice(before).some(([name]) => /send_prompt|search|read_|copy_|clipboard/.test(name))).toBe(false);
});

it.each(['scroll', 'blur', 'revision', 'reflow'])('cannot redirect a revoked summary command after %s', async cause => {
  const { open, option, scroller, details, search, header } = await compactionMenu(cause === 'revision');
  await open();
  expect(option()?.getAttribute('aria-selected')).toBe('true');
  if (cause === 'scroll') {
    await act(async () => {
      scroller.scrollTop += 16;
      scroller.dispatchEvent(new Event('scroll'));
      scroller.scrollTop -= 16;
    });
  } else if (cause === 'blur') {
    await act(async () => { window.dispatchEvent(new Event('blur')); });
  } else if (cause === 'revision') {
    await pulse({ type: 'context_compacted', session_id: SESSION_ID, summary: 'newest',
      compacted_up_to_message_id: 'q' });
  } else {
    header.getBoundingClientRect = () => new DOMRect(60, 135, 180, 30);
    await click(option()!);
  }
  expect(option()?.getAttribute('aria-disabled')).toBe('true');
  await pressed('Enter');
  await search('compaction ');
  await pressed('Enter');
  expect(details.open).toBe(false);
  expect(container.querySelector('.palette-panel')).not.toBeNull();
  expect(bridge.invoke.mock.calls.some(([name]) => name === 'compact_now')).toBe(false);
});

it('opens context usage from the palette, inspects reported steps and summaries and returns focus', async () => {
  await mount({ messages: [
    userMessage('q', 'PRIVATE question'),
    assistantMessage('a', [textPart('PRIVATE response'), stepMetaPart()]),
    { ...userMessage('s', ''), parts: [compactionPart('PRIVATE summary')] },
    assistantMessage('b', [stepMetaPart({ model_id: 'PRIVATE-retired', input_tokens: 14 })]),
    assistantMessage('c', [textPart('PRIVATE unreported')]),
  ] });
  const input = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  input.focus();
  await pressed('k', { code: 'KeyK', ctrlKey: true, shiftKey: true });
  await click(container.querySelector<HTMLElement>('.palette-command-row[aria-label="View context usage"]')!);
  await click(named('Step history'));
  expect(document.activeElement).toBe(chart());
  expect(chart().getAttribute('aria-valuenow')).toBe('4');
  expect(dialog()!.textContent).toContain('Usage unavailable');
  await pressed('ArrowLeft');
  expect(dialog()!.textContent).toContain('Catalog context limitUnavailable');
  expect(named('Jump to message 1')).toBeUndefined();
  await pressed('ArrowDown');
  expect(dialog()!.textContent).toContain('Context compacted');
  await pressed('Home');
  expect(dialog()!.textContent).toContain('135 tokens');
  expect(dialog()!.textContent).toContain('Catalog context limit1,000');
  expect(dialog()!.textContent).toContain('Cache writes5');
  expect(dialog()!.innerHTML).not.toContain('PRIVATE');
  await pressed('End');
  await click(named('Overview'));
  expect(document.activeElement).toBe(named('Step history'));
  await pressed('Escape');
  await frame();
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(input);
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'compact_now' || cmd === 'send_prompt')).toBe(false);
});

it('keeps a selected reading stable during a live turn and follows new measurements only when requested', async () => {
  await mount({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
  await inspect();
  const report = (step: number): AgentEvent => ({
    type: 'step_finished', step, model_id: route.id, session_id: SESSION_ID, message_id: 'live' + step,
    usage: { input_tokens: step * 30, output_tokens: 20, cache_read_tokens: 10, cache_write_tokens: 0 },
    cost_usd: 0.05,
  });
  await pulse(report(2));
  expect(chart().getAttribute('aria-valuetext')).toContain('90 tokens');
  await pressed('Home');
  await pulse(report(3));
  expect(chart().getAttribute('aria-valuetext')).toContain('135 tokens');
  await click(named('Follow latest'));
  expect(chart().getAttribute('aria-valuetext')).toContain('120 tokens');
  await pressed('Home');
  await act(async () => {
    for (let step = 4; step < 110; step += 1) bridge.event?.({ payload: report(step) });
  });
  expect(dialog()!.textContent).toContain('selected reading left');
  expect(dialog()!.textContent).toContain('latest 96 entries');
  expect(chart().querySelectorAll('.context-bar')).toHaveLength(24);
  expect(named('Jump to message 1')).toBeUndefined();
  await pressed('End');
  expect(dialog()!.querySelector('[role="alert"]')).toBeNull();
  await pulse({ type: 'permission_requested', request: {
    id: 'decision', session_id: SESSION_ID, action: 'read', target: 'Read project',
  } });
  expect(dialog()).toBeNull();
  expect(container.querySelector('[role="alertdialog"]')).toBeTruthy();
});

it('starts reader navigation at the exact turn after an explicit usage jump', async () => {
  localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify({ screenReader: 'on' }));
  await mount();
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  await inspect();
  await click(named('Jump to message 1'));
  await frame();
  const target = container.querySelector('[data-prompt-turn][aria-current=true] > [data-prompt-focus]');
  expect(target).toBeTruthy();
  expect(document.activeElement).toBe(target);
  expect(target?.getAttribute('aria-label')).toBe('Turn 1 of 1 loaded');
  expect(target?.textContent).toBe('');
});

it.each([true, false])('jumps only while the exact owner retains focus, interrupted=%s', async (interrupted) => {
  await mount();
  const scroller = container.querySelector<HTMLElement>('.workbench-scroll')!;
  const row = scroller.querySelector<HTMLElement>('[data-prompt-turn]')!;
  vi.spyOn(row, 'getBoundingClientRect').mockReturnValue({ top: 240 } as DOMRect);
  await inspect();
  const before = scroller.scrollTop;
  const newer = document.createElement('input');
  container.appendChild(newer);
  // Intervene in the same event turn, before the scheduled jump frame.
  act(() => {
    named('Jump to message 1').click();
    if (interrupted) newer.focus();
  });
  if (interrupted) expect(document.activeElement).toBe(newer);
  await frame();
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(interrupted ? newer : scroller);
  expect(scroller.scrollTop).toBe(interrupted ? before : before + 224);
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'compact_now')).toBe(false);
});

const estimate: Extract<AgentEvent, { type: 'context_estimated' }> = {
  type: 'context_estimated', message_id: MESSAGE_ID, session_id: SESSION_ID,
  estimate: { instructions: 12, tool_definitions: 7, conversation: 400, tool_inputs: 3, file_results: 13000,
    worker_results: 30, tool_results: 40, media: 8, summaries: 1 },
};
const report: Extract<AgentEvent, { type: 'step_finished' }> = {
  type: 'step_finished', step: 1, session_id: SESSION_ID, message_id: MESSAGE_ID,
  model_id: route.id, cost_usd: 0.05,
  usage: { input_tokens: 150, output_tokens: 20, cache_read_tokens: 20, cache_write_tokens: 10 },
};
const toggle = () => dialog()!.querySelector<HTMLButtonElement>('.context-estimate button');
const live = { messages: [userMessage('q', 'PRIVATE')], busy: true,
  running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] };

it('shows only paired live estimates and preserves reported figures, history navigation and focus', async () => {
  await mount(live);
  // Empty chats have no header meter until their first reported step.
  expect(button()).toBeNull();
  await pressed('k', { code: 'KeyK', ctrlKey: true, shiftKey: true });
  await click(container.querySelector<HTMLElement>('.palette-command-row[aria-label="View context usage"]')!);
  const before = dialog()!.outerHTML;
  expect(dialog()!.textContent).toContain('No model usage yet');
  const trigger = document.activeElement;
  const calls = bridge.invoke.mock.calls.length;
  await pulse({ ...estimate, session_id: SESSION_ID_2 });
  await pulse(estimate);
  expect(dialog()!.outerHTML).toBe(before);
  expect(button()).toBeNull();
  expect(document.activeElement).toBe(trigger);
  expect(bridge.invoke.mock.calls).toHaveLength(calls);
  await pulse(report);
  expect(button().getAttribute('aria-label')).toContain('200 session tokens');
  expect(dialog()!.textContent).toContain('200 of 1,000');
  expect(toggle()?.textContent).toContain('13,501 tokens');
  expect(toggle()?.getAttribute('aria-expanded')).toBe('false');
  await pressed('Tab');
  expect(document.activeElement).toBe(toggle());
  await click(toggle()!);
  expect(toggle()?.getAttribute('aria-expanded')).toBe('true');
  const rows = dialog()!.querySelectorAll('.context-estimate dt');
  expect(Array.from(rows, (item) => item.textContent)).toEqual([
    'File results', 'Conversation', 'Other tool results', 'Worker results', 'Instructions',
    'Media', 'Tool definitions', 'Tool arguments', 'Summaries',
  ]);
  expect(dialog()!.textContent).toContain('File results13,000');
  expect(dialog()!.innerHTML).not.toContain('PRIVATE');
  await click(named('Step history'));
  expect(document.activeElement).toBe(chart());
  expect(chart().getAttribute('aria-valuetext')).toContain('200 tokens');
  expect(toggle()?.textContent).toContain('13,501 tokens');
  await pulse({ type: 'context_compacted', session_id: SESSION_ID, compacted_up_to_message_id: MESSAGE_ID,
    summary: 'PRIVATE summary' });
  expect(toggle()).toBeNull();
  await pressed('ArrowLeft');
  expect(toggle()?.textContent).toContain('13,501 tokens');
  await pressed('End');
  expect(toggle()).toBeNull();
  await click(named('Overview'));
  expect(toggle()).toBeNull();
  expect(document.activeElement).toBe(named('Step history'));
  expect(JSON.stringify(localStorage)).not.toContain('tool_definitions');
});

it('retains unknown usage, rejects cross-session counts and expires absent or malformed pairs', async () => {
  await mount(live);
  await pulse(estimate);
  await pulse({ ...report, cost_usd: 0,
    usage: { input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 } });
  await click(button());
  expect(button().title).toContain('Context usage has not been reported');
  expect(button().title).toContain('0 session tokens');
  expect(button().title).toContain('1 step without a reported price');
  expect(dialog()!.querySelector('progress')).toBeNull();
  expect(toggle()?.textContent).toContain('13,501 tokens');
  toggle()!.focus();
  await pulse({ ...estimate, session_id: SESSION_ID_2, message_id: MESSAGE_ID_2 });
  await pulse({ ...estimate, message_id: MESSAGE_ID_2, estimate: { ...estimate.estimate, file_results: -1 } });
  await pulse({ ...report, message_id: MESSAGE_ID_2, step: 2 });
  expect(button().title).toContain('Partial estimate, $0.0500 recorded');
  expect(toggle()).toBeNull();
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Close usage details');
  await click(named('Step history'));
  expect(toggle()).toBeNull();
  await pressed('Home');
  expect(dialog()!.textContent).toContain('Usage unavailable');
  expect(toggle()?.textContent).toContain('13,501 tokens');
});

it('replays an early pair only for a confirmed first send, without adopting a foreign root', async () => {
  await mount({ session: null, sessions: [], messages: [] });
  const invoke = bridge.invoke.getMockImplementation()!;
  let sent!: (receipt: unknown) => void;
  const waiting = new Promise((resolve) => { sent = resolve; });
  bridge.invoke.mockImplementation((cmd, args) => cmd === 'send_prompt' ? waiting : invoke(cmd, args));
  const field = container.querySelector<HTMLTextAreaElement>('.composer-input')!;
  await act(async () => {
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, 'Start');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await pressed('Enter', { code: 'Enter' });
  expect(bridge.invoke.mock.calls.some(([cmd]) => cmd === 'send_prompt')).toBe(true);
  await pulse({ ...estimate, session_id: SESSION_ID_2, estimate: { ...estimate.estimate, media: 1234567 } });
  await pulse({ ...report, session_id: SESSION_ID_2 });
  await pulse(estimate);
  await pulse(report);
  await act(async () => sent({ session_id: SESSION_ID, created_workspace: snapshot().workspace_path,
    created_session_at: session().created_at }));
  await click(button());
  expect(button().title).toContain('200 session tokens');
  expect(toggle()?.textContent).toContain('13,501 tokens');
  expect(dialog()!.innerHTML).not.toContain('1,234,567');
});

it('separates reasoning, shell, skills, web and resource tokens without changing measured usage or saving totals', async () => {
  await mount(live);
  await pulse({ ...estimate, estimate: { ...estimate.estimate, reasoning: 245, shell_results: 1207,
    skill_results: 164, web_results: 884, resource_results: 8500 } });
  await pulse(report);
  await click(button());
  expect(dialog()!.textContent).toContain('200 of 1,000');
  for (const tab of ['Overview', 'Step history']) {
    if (tab === 'Step history') await click(named(tab));
    expect(toggle()?.textContent).toContain('24,501 tokens');
    await click(toggle()!);
    const rows = dialog()!.querySelectorAll('.context-estimate dl > div');
    expect(rows).toHaveLength(14);
    expect(Array.from(rows).slice(0, 7).map((item) => item.textContent)).toEqual([
      'File results13,000', 'MCP resources8,500', 'Shell output1,207', 'Web results884',
      'Conversation400', 'Reasoning245', 'Skills164',
    ]);
    const shares = Array.from(rows, (row) => parseFloat(row.querySelector('i')!.style.width));
    expect(shares.reduce((sum, n) => sum + n, 0)).toBeCloseTo(100, 3);
    expect(dialog()!.textContent).not.toContain('PRIVATE');
  }
  expect(JSON.stringify(localStorage)).not.toContain('shell_results');
});

it('opens visible step text only by choice and returns to the selected chart without a send', async () => {
  await mount();
  await inspect();
  expect(dialog()?.querySelector('[data-step-excerpt]')).toBeNull();
  const messages = bridge.invoke.mock.calls.length;
  await click(named('Inspect step'));
  const excerpt = () => dialog()!.querySelector<HTMLElement>('[data-step-excerpt]')!;
  const item = (label: string) => dialog()!.querySelector<HTMLButtonElement>('[aria-label="' + label + '"]')!;
  expect(document.activeElement).toBe(named('Back to chart'));
  expect(excerpt().textContent).toBe('prompt');
  await click(item('Previous item'));
  expect(excerpt().textContent).toBe('prompt');
  await click(item('Next item'));
  expect(excerpt().textContent).toBe('reply');
  await click(named('Prompt1'));
  expect(excerpt().textContent).toBe('prompt');
  await click(named('Reply1'));
  expect(excerpt().textContent).toBe('reply');
  expect(item('Next item').getAttribute('aria-disabled')).toBe('true');
  excerpt().focus();
  await pressed('Tab');
  expect(document.activeElement).toBe(named('Jump to message 1'));
  await pressed('Tab', { shiftKey: true });
  expect(document.activeElement).toBe(excerpt());
  await click(named('Back to chart'));
  expect(document.activeElement).toBe(chart());
  expect(chart().getAttribute('aria-valuenow')).toBe('1');
  expect(bridge.invoke.mock.calls.slice(messages)).toEqual([]);
  await click(named('Inspect step'));
  await pressed('Escape');
  expect(dialog()).toBeNull();
});

it('does not replace the open detail as readings arrive or when the selected one retires', async () => {
  await mount({ busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] });
  await inspect();
  await click(named('Inspect step'));
  const next = (step: number): AgentEvent => ({
    type: 'step_finished', step, model_id: route.id, session_id: SESSION_ID, message_id: 'elsewhere' + step,
    usage: { input_tokens: step, output_tokens: 10, cache_read_tokens: 0, cache_write_tokens: 0 },
    cost_usd: 0,
  });
  await pulse(next(2));
  expect(dialog()?.querySelector('[data-step-excerpt]')?.textContent).toBe('prompt');
  await act(async () => {
    for (let step = 3; step < 110; step += 1) bridge.event?.({ payload: next(step) });
  });
  expect(dialog()?.querySelector('[role="alert"]')?.textContent).toContain('no longer available');
  expect(dialog()?.querySelector('[data-step-excerpt]')).toBeNull();
  expect(named('Jump to message 1')).toBeUndefined();
  await click(named('Back to chart'));
  expect(named('Inspect step')).toBeUndefined();
  expect(document.activeElement).toBe(chart());
});
