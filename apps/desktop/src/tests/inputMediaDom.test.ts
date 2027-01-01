// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import * as tabStrip from '../components/TopTabsBar';
import { enqueuePrompt, loadQueueStore, queueForSession, saveQueueStore } from '../lib/followups';
import { getContextMenuRequest, hideContextMenu } from '../components/ContextMenu';
import type { AgentEvent, ComposerCommand, WorkspaceSnapshot } from '../contract';
import { model, session, snapshot, userMessage, SESSION_ID } from './fixtures';
import { DEFAULT_PREFERENCES, savePreferences } from '../lib/preferences';
import { loadDraftState, loadDrafts, draftStorageKey, savePromptHistory } from '../lib/drafts';

// Record only shape, never a media body, file path or raw invoke payload.
const bridge = vi.hoisted(() => ({
  invoke: async (_name: string, _args?: unknown): Promise<unknown> => undefined,
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: (name: string, args?: unknown) => bridge.invoke(name, args) }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/plugin-dialog', () => ({
  open: async (options: { title?: string }) => options?.title === 'Attach audio or video'
    ? ['/fixture/voice.mp3'] : ['/fixture/document.pdf'],
}));
vi.mock('../components/TerminalPanel', () => ({ TerminalPanel: () => null }));
vi.mock('@tauri-apps/api/event', () => ({
  listen: async (name: string, receive: typeof bridge.event) => {
    if (name === 'agent-event') bridge.event = receive;
    return () => {};
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const pdf = '%PDF-1.4\n%%EOF';
const png = String.fromCharCode(137, 80, 78, 71, 13, 10, 26, 10);
const basic = model({ id: 'plain', input_media: { images: [], pdf: 'unsupported' } });
const capable = model({ id: 'vision', input_media: {
  images: ['image/png'], max_images: 1, max_encoded_image_bytes: 12, pdf: 'native',
} });
const gateway = model({ id: 'gateway', input_media: { pdf: 'gateway' } });
const sent: { files: number; priority: boolean; override?: string | null }[] = [];
let displayed: WorkspaceSnapshot;
let commands: ComposerCommand[];
let root: Root;
let container: HTMLDivElement;
let rejected: boolean;
const originalScroll = Element.prototype.scrollIntoView;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.stubGlobal('FileReader', class {
    result = '';
    onload?: () => void;
    readAsDataURL(file: File) {
      this.result = 'data:' + file.type + ';base64,' + btoa(file.type === 'application/pdf' ? pdf : png);
      queueMicrotask(() => this.onload?.());
    }
  });
  Element.prototype.scrollIntoView = vi.fn();
  commands = [];
  sent.length = 0;
  bridge.event = null;
  rejected = false;
  displayed = snapshot({
    session: session({ model_id: 'plain' }), model_id: 'plain', models: [basic, capable, gateway],
  });
  bridge.invoke = async (name, payload) => {
    const args = payload as { modelId: string; attachments?: unknown[]; fast?: unknown; overrides?: { model?: string } };
    switch (name) {
      case 'bootstrap': return displayed;
      case 'set_model':
        displayed = { ...displayed, model_id: args.modelId, session: session({ model_id: args.modelId }) };
        return displayed;
      case 'read_pdf_attachment':
        return { media_type: 'application/pdf', name: 'document.pdf', data: btoa(pdf), size: pdf.length };
      case 'send_prompt':
        sent.push({ files: args.attachments?.length ?? 0, priority: !!args.fast, override: args.overrides?.model });
        if (rejected) throw new Error('Rejected by the fixture');
        return { session_id: SESSION_ID };
      case 'get_home_overview': return { workspace_path: displayed.workspace_path, projects: [], sessions: [] };
      case 'get_composer_menu': return { files: [], commands, skills: [], mcp_prompts: [] };
      case 'list_empty_sessions':
      case 'list_projects':
      case 'pending_questions':
      case 'pending_secret_requests': return [];
      default: throw new Error('Unexpected fixture request');
    }
  };
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  Element.prototype.scrollIntoView = originalScroll;
  localStorage.clear();
  vi.unstubAllGlobals();
});

const mount = () => act(async () => root.render(createElement(App)));
const input = () => container.querySelector<HTMLTextAreaElement>('.composer-input')!;
const send = () => container.querySelector<HTMLButtonElement>('.composer-send')!;
const issue = () => container.querySelector('.composer-media-conflict')?.textContent ?? '';
const warning = () => container.querySelector('.composer-media-warning')?.textContent ?? '';
const count = () => container.querySelectorAll('.composer-attachment').length;
const click = (selector: string) => act(async () => document.querySelector<HTMLElement>(selector)!.click());
const enter = (altKey = false) => act(async () => {
  input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', altKey, bubbles: true, cancelable: true }));
});
const type = (text: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(input(), text);
  input().dispatchEvent(new Event('input', { bubbles: true }));
});
async function attach(via: 'picker' | 'drop' | 'paste', kind: 'png' | 'pdf' = 'pdf') {
  const bytes = Uint8Array.from(kind === 'pdf' ? pdf : png, (byte) => byte.charCodeAt(0));
  const file = new File([bytes], 'fixture.' + kind, {
    type: kind === 'pdf' ? 'application/pdf' : 'image/png',
  });
  await act(async () => {
    if (via === 'picker') {
      const picker = container.querySelector<HTMLInputElement>('[data-testid=composer-pdf-input]')!;
      Object.defineProperty(picker, 'files', { value: [file], configurable: true });
      picker.dispatchEvent(new Event('change', { bubbles: true }));
    } else {
      const event = new Event(via, { bubbles: true, cancelable: true });
      Object.defineProperty(event, via === 'paste' ? 'clipboardData' : 'dataTransfer',
        { value: { files: [file], types: ['Files'] } });
      input().dispatchEvent(event);
    }
  });
}

async function pick(id: string) {
  await click('.composer-model-trigger');
  await click('[data-model-id="' + id + '"]');
}

it.each(['picker', 'drop', 'paste'] as const)('keeps the draft and attachment from %s through model changes', async (via) => {
  await mount();
  await type('Keep this draft');
  await attach(via);
  expect(count()).toBe(1);
  expect(send().disabled).toBe(true);
  expect(issue()).toContain('PDF documents are unsupported');
  expect(issue()).toContain('another model');
  await enter();
  await enter(true);
  expect(sent.length).toBe(0);
  expect(input().value).toBe('Keep this draft');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('Keep this draft');
  await click('.composer-media-review button');
  expect(document.querySelector('[data-model-id="plain"] [data-conflict]')?.textContent).toContain('Incompatible files');
  await click('[data-model-id="vision"]');
  expect(send().disabled).toBe(false);
  expect(issue()).toBe('');
  await pick('plain');
  expect(send().disabled).toBe(true);
  await pick('gateway');
  expect(warning()).toContain('OCR on each request');
  expect(warning()).not.toContain('fixture.pdf');
  expect(input().value).toBe('Keep this draft');
  expect(count()).toBe(1);
  await enter();
  expect(sent).toEqual([{ files: 1, priority: false, override: undefined }]);
});

it('shows a native PDF picker hint and keeps a guarded attachment until removal', async () => {
  await mount();
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await type('Question');
  await click('.composer-plus');
  const item = Array.from(document.querySelectorAll<HTMLButtonElement>('.plus-menu-item'))
    .find((button) => button.textContent?.includes('Attach PDF'))!;
  expect(item.title).toBe('No PDF support');
  await act(async () => {
    item.click();
    await vi.dynamicImportSettled();
  });
  expect(count()).toBe(1);
  expect(send().disabled).toBe(true);
  await click('.composer-attachment-remove');
  expect(send().disabled).toBe(false);
  expect(issue()).toBe('');
  expect(sent.length).toBe(0);
});

const voice = {
  media_type: 'audio/mpeg', name: 'voice.mp3', size: 6, data: btoa('\xff\xfb\x90\x00\x01\x02'),
} as const;
const recordingCard = () => container.querySelector<HTMLElement>('[data-testid=composer-recording]');
const enableRecordings = () => {
  displayed = { ...displayed, models: [
    basic, model({ id: 'audio', input_media: { recordings: 'audio' } }),
    model({ id: 'video', input_media: { recordings: 'audio_video' } }),
  ] };
};
async function chooseRecording() {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await click('.composer-plus');
  const row = [...document.querySelectorAll<HTMLButtonElement>('.plus-menu-item')]
    .find((button) => button.textContent?.includes('Attach audio or video'))!;
  await act(async () => {
    row.click();
    await vi.dynamicImportSettled();
  });
}

it('keeps the selected draft range, checks model changes, never queues and sends only the selected audio', async () => {
  enableRecordings();
  const original = bridge.invoke;
  let correct = false;
  bridge.invoke = async (name, args) => {
    if (name === 'read_recording_attachment') return voice;
    if (name === 'send_prompt') {
      const payload = args as { attachments: { data: string; name: string; media_type: string }[] };
      const file = payload.attachments[0];
      correct = payload.attachments.length === 1 && Object.keys(file).length === 3 &&
        file.media_type === voice.media_type && file.name === voice.name && file.data === voice.data;
    }
    return original(name, args);
  };
  await mount();
  await type('Tell me about this');
  input().focus();
  input().setSelectionRange(5, 7);
  await chooseRecording();
  expect(recordingCard()?.textContent).toContain('voice.mp3');
  expect(recordingCard()?.textContent).toContain('Audio');
  expect([input().selectionStart, input().selectionEnd]).toEqual([5, 7]);
  expect(send().disabled).toBe(true);
  expect(issue()).toContain('Audio is unsupported');
  await enter();
  await enter(true);
  expect(sent).toHaveLength(0);
  await pick('audio');
  expect(send().disabled).toBe(false);
  expect(warning()).toContain('saves recordings in this chat');
  expect(sent).toHaveLength(0);
  expect(count()).toBe(1);
  // The exact-content proof resolves asynchronously via Web Crypto.
  // Alternate follow-up is an explicit standard-speed send when idle.
  await enter(true);
  await act(async () => { await vi.waitFor(() => expect(sent).toHaveLength(1)); });
  expect(sent).toEqual([{ files: 1, priority: false, override: undefined }]);
  expect(queueForSession(loadQueueStore(), SESSION_ID)).toHaveLength(0);
  expect(correct).toBe(true);
  expect(count()).toBe(0);
  expect(container.querySelector('[data-testid=turn-recording]')?.textContent).toContain('Audio');
  expect(container.querySelector('audio,video,[data-testid=turn-recording] img')).toBeNull();
  expect(container.innerHTML).not.toContain(voice.data);
  expect(JSON.stringify(localStorage)).not.toContain(voice.data);
});

it('inspects a dropped video locally, supports deletion, and refuses audio-only models', async () => {
  enableRecordings();
  let inspections = 0;
  const original = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name !== 'inspect_recording_attachment') return original(name, args);
    const upload = args as { name: string; data: string };
    if (upload.name !== 'clip.mp4' || upload.data !== btoa('clip')) throw new Error('Wrong file');
    inspections++;
    return { media_type: 'video/mp4', name: upload.name, size: 4 };
  };
  await mount();
  await pick('audio');
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  const clip = new File(['clip'], 'clip.mp4', { type: 'video/mp4' });
  Object.defineProperty(clip, 'arrayBuffer', { value: async () => new TextEncoder().encode('clip').buffer });
  await act(async () => {
    const event = new Event('drop', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'dataTransfer', { value: { files: [clip], types: ['Files'] } });
    input().dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });
  expect(inspections).toBe(1);
  expect(recordingCard()?.dataset.kind).toBe('video');
  expect(issue()).toContain('Video is unsupported');
  expect(send().disabled).toBe(true);
  await pick('video');
  expect(send().disabled).toBe(false);
  await click('[aria-label="Remove clip.mp4"]');
  expect(count()).toBe(0);
  expect(send().disabled).toBe(true);
  expect(sent).toHaveLength(0);
});

it('keeps recording bytes out of both the follow-up queue and steering', async () => {
  displayed = { ...displayed, models: [{ ...basic, input_media: { recordings: 'audio' } }],
    busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] };
  const original = bridge.invoke;
  let steers = 0;
  bridge.invoke = async (name, args) => {
    if (name === 'read_recording_attachment') return voice;
    if (name === 'steer_prompt') steers++;
    return original(name, args);
  };
  await mount();
  await type('Review this');
  await chooseRecording();
  await enter();
  await enter(true);
  expect(sent).toHaveLength(0);
  expect(steers).toBe(0);
  expect(queueForSession(loadQueueStore(), SESSION_ID)).toHaveLength(0);
  expect(count()).toBe(1);
  expect(input().value).toBe('Review this');
  expect(JSON.stringify(localStorage)).not.toContain(voice.data);
});

it('never adopts a late recording from an abandoned composer', async () => {
  const original = bridge.invoke;
  let finish!: () => void;
  bridge.invoke = async (name, args) => {
    if (name === 'read_recording_attachment') return new Promise((resolve) => { finish = () => resolve(voice); });
    return original(name, args);
  };
  await mount();
  await type('Keep');
  await chooseRecording();
  expect(send().disabled).toBe(true);
  await click('.sidebar-brand');
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', ctrlKey: true, bubbles: true, cancelable: true }));
  });
  await act(async () => { finish(); });
  expect(input().value).toBe('Keep');
  expect(count()).toBe(0);
  expect(send().disabled).toBe(false);
  expect(sent).toHaveLength(0);
});

it('never echoes unsafe picker or send errors and recovers rejected recordings in memory', async () => {
  enableRecordings();
  let reads = 0;
  let attempts = 0;
  const original = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name === 'read_recording_attachment') {
      if (++reads === 1) throw new Error('Private path /fixture/voice.mp3');
      if (reads === 2) return { ...voice, media_type: 'image/png' };
      return voice;
    }
    if (name === 'send_prompt') {
      attempts++;
      throw new Error('Private error ' + voice.data);
    }
    return original(name, args);
  };
  await mount();
  await pick('audio');
  await type('Keep');
  await chooseRecording();
  expect(container.textContent).toContain('Could not read that recording.');
  expect(container.textContent).not.toContain('Private path');
  await chooseRecording();
  expect(count()).toBe(0);
  await chooseRecording();
  expect(send().disabled).toBe(false);
  await enter();
  await act(async () => { await vi.waitFor(() => expect(attempts).toBe(1)); });
  expect(attempts).toBe(1);
  expect(count()).toBe(1);
  expect(input().value).toBe('Keep');
  expect(container.textContent).toContain('Check the recording format and model');
  expect(container.innerHTML).not.toContain(voice.data);
  expect(container.innerHTML).not.toContain('Private error');
  expect(JSON.stringify(localStorage)).not.toContain(voice.data);
});

it('uses the actual optimized format and count for pasted and dropped images', async () => {
  await mount();
  await attach('paste', 'png');
  expect(issue()).toContain('Images are unsupported');
  await pick('vision');
  expect(send().disabled).toBe(false);
  await attach('drop', 'png');
  expect(count()).toBe(2);
  expect(issue()).toContain('Maximum 1 image');
  await enter();
  expect(sent.length).toBe(0);
  await click('.composer-attachment-remove');
  await enter();
  expect(sent).toEqual([{ files: 1, priority: false, override: undefined }]);
});

it.each(['pdf', 'png'] as const)('keeps the selected model for a %s already in the tray through rejection and retry', async kind => {
  commands = [
    { name: 'inspectfile', description: 'Inspect', template: 'Inspect', model: 'vision', builtin: false, hint: null },
  ];
  await mount();
  await attach(kind === 'pdf' ? 'picker' : 'paste', kind);
  expect(count()).toBe(1);
  expect(send().disabled).toBe(true);
  await type('/inspectf');
  await click('[role="option"][aria-label="/inspectfile"]');
  expect(input().value).toBe('/inspectfile ');
  expect(count()).toBe(1);
  expect(send().disabled).toBe(false);
  expect(sent).toEqual([]);
  rejected = true;
  await enter();
  const request = { files: 1, priority: false, override: 'vision' };
  expect(sent).toEqual([request]);
  expect(input().value).toBe('/inspectfile ');
  expect(count()).toBe(1);
  rejected = false;
  await enter();
  expect(sent).toEqual([request, request]);
});

it('keeps staged media with a picked text-only command or worker, without falling back to the chat model', async () => {
  commands = [
    { name: 'textonly', description: 'Text', template: 'Read $ARGUMENTS', model: 'plain', builtin: false, hint: null },
    { name: 'workercheck', description: 'Worker', template: 'Inspect $1', subtask: true, agent: 'explore', builtin: false, hint: null },
  ];
  await mount();
  await pick('vision');
  await attach('picker');
  for (const name of ['textonly', 'workercheck']) {
    await type('/' + name);
    await enter();
    expect(input().value).toBe('/' + name + ' ');
    expect(issue()).toContain(name === 'textonly' ? 'PDF documents are unsupported' : 'Subtask commands');
    await enter();
    expect(sent).toEqual([]);
    expect(count()).toBe(1);
  }
});

it.each(['typed', 'picked'])('sends a %s qualified command with the original selector, PDF and image', async route => {
  const name = 'inspectmedia';
  const target = 'anthropic/vision#high';
  commands = [{ name, description: 'Inspect', template: 'Inspect $ARGUMENTS', model: target, builtin: false, hint: null }];
  await mount();
  await attach('picker');
  await attach('paste', 'png');
  expect(count()).toBe(2);
  expect(send().disabled).toBe(true);
  if (route === 'picked') {
    await type('/inspectm');
    await click('[role="option"][aria-label="/inspectmedia"]');
    expect(input().value).toBe('/inspectmedia ');
  } else {
    await type('/inspectmedia both');
  }
  expect(sent).toEqual([]);
  expect(issue()).toBe('');
  expect(send().disabled).toBe(false);
  await enter();
  expect(sent).toEqual([{ files: 2, priority: false, override: target }]);
});

it.each(['duplicate', 'literal'])('preserves the media tray when a %s row blocks the selected command', async mode => {
  const target = mode === 'duplicate' ? 'vision' : 'anthropic/vision#high';
  displayed = { ...displayed, models: [capable, { ...basic, provider: 'other', id: target }] };
  commands = [{ name: 'inspectfile', description: 'Check', template: 'Check', model: target, builtin: false, hint: null }];
  await mount();
  await type('/inspectf');
  await enter();
  await attach('picker');
  expect(issue()).toContain(mode === 'duplicate' ? 'unavailable' : 'PDF documents are unsupported');
  expect(send().disabled).toBe(true);
  await enter();
  expect(count()).toBe(1);
  expect(input().value).toBe('/inspectfile ');
  expect(sent).toEqual([]);
});

it('rechecks restored files after rejection and follows command-specific model overrides', async () => {
  commands = [
    { name: 'see', description: 'See', template: 'See $ARGUMENTS', model: 'vision', builtin: false, hint: null },
    { name: 'text', description: 'Text', template: 'Text $ARGUMENTS', model: 'plain', builtin: false, hint: null },
  ];
  await mount();
  await type('/see this');
  await attach('picker');
  expect(send().disabled).toBe(false);
  rejected = true;
  await enter();
  expect(sent).toEqual([{ files: 1, priority: false, override: 'vision' }]);
  expect(count()).toBe(1);
  expect(input().value).toBe('/see this');
  await pick('vision');
  await type('/text new');
  expect(issue()).toContain('change the command');
  await enter();
  expect(sent.length).toBe(1);
  expect(input().value).toBe('/text new');
  expect(count()).toBe(1);
});

it('warns for gateway processing of historical PDFs without treating history as newly staged files', async () => {
  displayed = { ...displayed, messages: [{ ...userMessage('ask', 'earlier'),
    parts: [{ type: 'document', media_type: 'application/pdf', data: btoa(pdf), name: 'original.pdf' }] }] };
  await mount();
  expect(count()).toBe(0);
  expect(issue()).toBe('');
  await pick('gateway');
  expect(warning()).toContain('including chat history');
  expect(warning()).not.toContain('original.pdf');
  await pick('vision');
  expect(warning()).toBe('');
});


const press = (key: string, isComposing = false) => act(async () => {
  input().dispatchEvent(new KeyboardEvent('keydown', { key, isComposing, bubbles: true, cancelable: true }));
});

function mentionRows() {
  return [...container.querySelectorAll<HTMLElement>('[role=option][data-mention-kind=attachment]')];
}

const selectRange = (start: number, end = start) => act(async () => {
  input().focus();
  input().setSelectionRange(start, end, 'backward');
  input().dispatchEvent(new Event('select', { bubbles: true }));
});

it('links only chosen media, keeps mixed file order and restores links on a rejected send', async () => {
  const original = bridge.invoke;
  const evidence: { promptMatches: boolean; media: string[]; onlyUploadFields: boolean }[] = [];
  let expected = 'Compare @fixture.pdf and @fixture-2.pdf [attachment 3 of 3, PDF] with @fixture.png [attachment 2 of 3, image] ';
  bridge.invoke = async (name, args) => {
    if (name === 'send_prompt') {
      const { prompt, attachments } = args as { prompt: string; attachments: { media_type: string }[] };
      evidence.push({
        promptMatches: prompt === expected,
        media: attachments.map((file) => file.media_type),
        onlyUploadFields: attachments.every((file) => Object.keys(file).sort().join(',') === 'data,media_type,name'),
      });
    }
    return original(name, args);
  };
  await mount();
  await pick('vision');
  await attach('paste');
  await attach('drop', 'png');
  await attach('paste');
  expect(input().value).toBe('');
  await type('Compare @fixture.pdf and @pdf');
  expect(mentionRows()).toHaveLength(2);
  expect(mentionRows()[1].textContent).toContain('@fixture-2.pdf');
  await press('ArrowDown');
  expect(input().getAttribute('aria-activedescendant')).toBe(mentionRows()[1].id);
  await press('Enter', true);
  expect(input().value).toBe('Compare @fixture.pdf and @pdf');
  await press('Tab');
  expect(input().value).toBe('Compare @fixture.pdf and @fixture-2.pdf ');
  await type(input().value + 'with @png');
  expect(mentionRows()).toHaveLength(1);
  await press('Enter');
  expect(document.activeElement).toBe(input());
  const draft = 'Compare @fixture.pdf and @fixture-2.pdf with @fixture.png ';
  expect(input().value).toBe(draft);
  expect(sent).toHaveLength(0);
  rejected = true;
  await enter();
  expect(evidence).toEqual([{
    promptMatches: true, onlyUploadFields: true, media: ['application/pdf', 'image/png', 'application/pdf'],
  }]);
  expect(input().value).toBe(draft);
  expect(count()).toBe(3);
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(draft);
  expect(JSON.stringify(localStorage)).not.toContain(btoa(pdf));
  await click('[aria-label="Remove fixture-2.pdf"]');
  expect(input().value).toBe('Compare @fixture.pdf and with @fixture.png ');
  expect(document.activeElement).toBe(input());
  expected = 'Compare @fixture.pdf and with @fixture.png [attachment 2 of 2, image] ';
  rejected = false;
  await enter();
  expect(evidence[1]).toEqual({
    promptMatches: true, onlyUploadFields: true, media: ['application/pdf', 'image/png'],
  });
  expect(count()).toBe(0);
});

it('removes only linked spans and leaves a same-name re-add and identical manual replacement alone', async () => {
  await mount();
  await attach('paste');
  await type('A replacement here');
  await selectRange(2, 13);
  await click('[aria-label="Mention @fixture.pdf"]');
  expect(input().value).toBe('A @fixture.pdf here');
  expect(input().selectionStart).toBe(15);
  await selectRange(0);
  await click('[aria-label="Mention @fixture.pdf"]');
  const both = '@fixture.pdf A @fixture.pdf here';
  expect(input().value).toBe(both);
  await selectRange(0, 12);
  await act(async () => {
    // Native paste can replace a token with exactly the same text. The
    // resulting string alone cannot distinguish the two occurrences.
    const init = { bubbles: true, inputType: 'insertFromPaste', data: '@fixture.pdf' };
    input().dispatchEvent(new InputEvent('beforeinput', init));
    input().setSelectionRange(12, 12);
    input().dispatchEvent(new InputEvent('input', init));
  });
  await selectRange(13, both.length);
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('@fixture.pdf A here');
  expect([input().selectionStart, input().selectionEnd, input().selectionDirection])
    .toEqual([13, input().value.length, 'backward']);
  await attach('drop');
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('@fixture.pdf A here');
});

it('keeps prompt history independent from identical attachment text and restores the parked links', async () => {
  savePromptHistory(['Look @fixture.pdf now']);
  await mount();
  await attach('paste');
  await type('Look now');
  await selectRange(5);
  await click('[aria-label="Mention @fixture.pdf"]');
  expect(input().value).toBe('Look @fixture.pdf now');
  await selectRange(0);
  await press('ArrowUp');
  expect(input().dataset.historyRecall).toBe('true');
  expect(input().value).toBe('Look @fixture.pdf now');
  await press('ArrowDown');
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Look now');
  await attach('paste');
  await selectRange(input().value.length);
  await press('ArrowUp');
  expect(input().value).toBe('Look now');
  await selectRange(0);
  await press('ArrowUp');
  expect(input().value).toBe('Look @fixture.pdf now');
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Look @fixture.pdf now');
});

it('never links recalled raw text or a re-added same-name file to a different session', async () => {
  const first = session({ model_id: 'plain', title: 'Previous chat' });
  const other = session({ id: '11111111-2222-4333-8444-555555555555', model_id: 'plain', title: 'Next chat' });
  displayed = { ...displayed, session: first, sessions: [first, other] };
  const original = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name === 'load_session') {
      const selected = (args as { sessionId: string }).sessionId;
      displayed = { ...displayed, session: selected === first.id ? first : other };
      return displayed;
    }
    return original(name, args);
  };
  await mount();
  await attach('paste');
  await type('Review ');
  await click('[aria-label="Mention @fixture.pdf"]');
  expect(input().value).toBe('Review @fixture.pdf ');
  await click('.session-row[data-session-id="' + other.id + '"]');
  expect(count()).toBe(0);
  expect(input().value).toBe('');
  await type('Review @fixture.pdf ');
  await attach('paste');
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Review @fixture.pdf ');
  await click('.session-row[data-session-id="' + first.id + '"]');
  expect(input().value).toBe('Review @fixture.pdf ');
  expect(count()).toBe(0);
  expect(sent).toHaveLength(0);
});

it('cleans a parked draft on chip removal without altering the currently recalled text', async () => {
  savePromptHistory(['Earlier @fixture.pdf question']);
  await mount();
  await attach('paste');
  await type('Current now');
  await selectRange(8);
  await click('[aria-label="Mention @fixture.pdf"]');
  expect(input().value).toBe('Current @fixture.pdf now');
  await selectRange(8);
  await press('ArrowUp');
  expect(input().value).toBe('Current @fixture.pdf now');
  expect(input().selectionStart).toBe(8);
  await selectRange(0);
  await press('ArrowUp');
  expect(input().value).toBe('Earlier @fixture.pdf question');
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Earlier @fixture.pdf question');
  await selectRange(input().value.length);
  await press('ArrowDown');
  expect(input().value).toBe('Current now');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('Current now');
});

it('applies each native edit once even if the command performs a partial replacement', async () => {
  const original = Object.getOwnPropertyDescriptor(document, 'execCommand');
  const commands: string[] = [];
  Object.defineProperty(document, 'execCommand', {
    configurable: true,
    value(command: string, _show: boolean, text?: string) {
      commands.push(command);
      const field = input();
      const partial = field.value.slice(0, field.selectionStart) + (text?.slice(0, 2) ?? '') +
        field.value.slice(field.selectionEnd - 1);
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, partial);
      field.dispatchEvent(new Event('input', { bubbles: true }));
      return true;
    },
  });
  try {
    await mount();
    await attach('paste');
    await type('Text @pdf');
    await press('Enter');
    expect(input().value).toBe('Text @fixture.pdf ');
    await click('[aria-label="Remove fixture.pdf"]');
    expect(input().value).toBe('Text ');
    expect(commands).toEqual(['insertText', 'delete']);
  } finally {
    if (original) Object.defineProperty(document, 'execCommand', original);
    else delete (document as { execCommand?: unknown }).execCommand;
  }
});

it('allows the chip to complete a live query after pointer-down without inserting it twice', async () => {
  await mount();
  await attach('paste');
  await type('Inspect @fix');
  const chip = container.querySelector<HTMLButtonElement>('[aria-label="Mention @fixture.pdf"]')!;
  await act(async () => { chip.dispatchEvent(new Event('pointerdown', { bubbles: true })); });
  await act(async () => chip.click());
  expect(input().value).toBe('Inspect @fixture.pdf ');
  expect(input().selectionStart).toBe(input().value.length);
  expect(mentionRows()).toHaveLength(0);
  expect(sent).toHaveLength(0);
});

async function browserEdit(text: string, inputType: 'historyUndo' | 'historyRedo' | 'deleteContentBackward') {
  await act(async () => {
    const field = input();
    field.focus();
    field.dispatchEvent(new InputEvent('beforeinput', { inputType, bubbles: true }));
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(field, text);
    field.dispatchEvent(new InputEvent('input', { inputType, bubbles: true }));
  });
}

async function mediaKey(key: string, mods: KeyboardEventInit = {}): Promise<boolean> {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ctrlKey: true, ...mods });
  await act(async () => { input().dispatchEvent(event); });
  return event.defaultPrevented;
}

it('round-trips a removed linked file, mixed order, duplicate links and backward selection through native history', async () => {
  const original = bridge.invoke;
  let matched = false;
  bridge.invoke = async (name, args) => {
    if (name === 'send_prompt') {
      const upload = args as { prompt: string; attachments: { media_type: string; data: string }[] };
      const linked = '@fixture.pdf [attachment 1 of 2, PDF]';
      matched = upload.prompt === linked + ' Look ' + linked + ' now' &&
        upload.attachments.length === 2 &&
        upload.attachments[0].media_type === 'application/pdf' && upload.attachments[0].data === btoa(pdf) &&
        upload.attachments[1].media_type === 'image/png' && upload.attachments[1].data === btoa(png);
    }
    return original(name, args);
  };
  await mount();
  await pick('vision');
  await attach('paste');
  await attach('drop', 'png');
  await type('Look now');
  await selectRange(5);
  await click('[aria-label="Mention @fixture.pdf"]');
  await selectRange(0);
  await click('[aria-label="Mention @fixture.pdf"]');
  const before = '@fixture.pdf Look @fixture.pdf now';
  expect(input().value).toBe(before);
  await selectRange(13, 17);
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Look now');
  expect(count()).toBe(1);
  expect(await mediaKey('z')).toBe(false);
  await browserEdit(before, 'historyUndo');
  expect(count()).toBe(2);
  expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([13, 17, 'backward']);
  await browserEdit('Look now', 'historyRedo');
  expect([input().selectionStart, input().selectionEnd]).toEqual([0, 4]);
  expect(count()).toBe(1);
  await browserEdit(before, 'historyUndo');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe(before);
  expect(JSON.stringify(localStorage)).not.toContain(btoa(pdf));
  await enter();
  expect(matched).toBe(true);
  expect(count()).toBe(0);
  await browserEdit(before, 'historyUndo');
  expect(count()).toBe(0);
});

it('undoes a card-only removal in the focused field and invalidates redo on a new edit', async () => {
  await mount();
  await attach('paste');
  await type('Look now');
  await selectRange(1, 4);
  await click('[aria-label="Remove fixture.pdf"]');
  expect(count()).toBe(0);
  expect(document.activeElement).toBe(input());
  expect(await mediaKey('z', { isComposing: true })).toBe(false);
  expect(await mediaKey('z', { altKey: true })).toBe(false);
  expect(await mediaKey('z', { repeat: true })).toBe(false);
  expect(count()).toBe(0);
  expect(await mediaKey('z')).toBe(true);
  expect(count()).toBe(1);
  expect(input().value).toBe('Look now');
  expect([input().selectionStart, input().selectionEnd]).toEqual([1, 4]);
  expect(await mediaKey('y')).toBe(true);
  expect(count()).toBe(0);
  expect(await mediaKey('z')).toBe(true);
  expect(await mediaKey('Z', { shiftKey: true })).toBe(true);
  expect(count()).toBe(0);
  expect(await mediaKey('z')).toBe(true);
  await type('A different request');
  expect(await mediaKey('y')).toBe(false);
  expect(count()).toBe(1);
  expect(sent).toHaveLength(0);
});

it('preserves the staged file across ordinary token deletion, undo and custom text edits', async () => {
  await mount();
  await attach('paste');
  await type('Look now');
  await selectRange(5);
  await click('[aria-label="Mention @fixture.pdf"]');
  await selectRange(5, 18);
  await browserEdit('Look now', 'deleteContentBackward');
  expect(count()).toBe(1);
  await browserEdit('Look @fixture.pdf now', 'historyUndo');
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Look now');
  expect(count()).toBe(0);
  await attach('drop');
  await browserEdit('Look @fixture.pdf now', 'historyUndo');
  expect(count()).toBe(1);
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Look @fixture.pdf now');
});

it('discards file-only undo when history recall or a send takes ownership of the editor', async () => {
  savePromptHistory(['Look now']);
  await mount();
  await pick('vision');
  await attach('paste');
  await type('Look now');
  await click('[aria-label="Remove fixture.pdf"]');
  await selectRange(0);
  await press('ArrowUp');
  await press('ArrowDown');
  expect(await mediaKey('z')).toBe(false);
  expect(count()).toBe(0);
  await attach('paste');
  await click('[aria-label="Remove fixture.pdf"]');
  await enter();
  expect(sent.map(({ files }) => files)).toEqual([0]);
  await type('Look now');
  expect(await mediaKey('z')).toBe(false);
  expect(count()).toBe(0);
});

const textFile = (data: string, directory = false) => ({
  name: directory ? 'source' : 'notes.md', media_type: directory ? 'text/x-directory-list' : 'text/plain',
  data, size: new TextEncoder().encode(data).length,
});

async function localPick(directory = false) {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await click('.composer-plus');
  const item = [...document.querySelectorAll<HTMLButtonElement>('.plus-menu-item')].find((button) =>
    button.textContent?.includes(directory ? 'Attach folder listing' : 'Attach text file'))!;
  expect(item.disabled).toBe(false);
  await act(async () => { item.click(); });
}

async function textTransfer(kind: 'paste' | 'drop', data: string) {
  const file = new File([data], 'notes.md', { type: 'text/markdown' });
  Object.defineProperty(file, 'arrayBuffer', { value: async () => new TextEncoder().encode(data).buffer });
  const event = new Event(kind, { bubbles: true, cancelable: true });
  Object.defineProperty(event, kind === 'paste' ? 'clipboardData' : 'dataTransfer', {
    value: { files: [file], types: ['Files', 'text/plain'] },
  });
  await act(async () => { input().dispatchEvent(event); });
  return event.defaultPrevented;
}

it('picks files and folder names with a bound chat, previews inert text and sends only names and bytes', async () => {
  const original = bridge.invoke;
  const text = '<a href="https://invalid.test">ignored</a>' + 'A'.repeat(17_000) + '😀';
  const listing = 'Cargo.toml\nsrc/';
  let filesMatched = false;
  const pickerChecks: boolean[] = [];
  bridge.invoke = async (name, args) => {
    if (name === 'pick_local_context') {
      const directory = pickerChecks.length === 1;
      const target = args as { workspacePath?: string; sessionId?: string; directory?: boolean };
      pickerChecks.push(target.workspacePath === displayed.workspace_path && target.sessionId === SESSION_ID &&
        target.directory === directory && Object.keys(target).length === 3);
      return directory ? textFile(listing, true) : textFile(text);
    }
    if (name === 'send_prompt') {
      const { prompt, attachments } = args as { prompt: string; attachments: unknown[] };
      filesMatched = !prompt && attachments.length === 2 &&
        attachments.every((entry, i) => {
          const expected = i === 0 ? textFile(text) : textFile(listing, true);
          const upload = entry as typeof expected;
          return upload.data === expected.data && upload.name === expected.name &&
            upload.media_type === expected.media_type && Object.keys(upload).length === 3;
        });
    }
    return original(name, args);
  };
  await mount();
  await localPick();
  await localPick(true);
  expect(pickerChecks).toEqual([true, true]);
  expect(count()).toBe(2);
  expect(issue()).toBe('');
  expect(send().disabled).toBe(false);
  expect(container.textContent).not.toContain('invalid.test');
  expect(container.textContent).not.toContain('Cargo.toml');
  const preview = () => container.querySelector<HTMLElement>('.composer-context-preview pre')!;
  await click('[aria-label="Review notes.md"]');
  expect(document.activeElement).toBe(preview());
  expect(preview().childElementCount).toBe(0);
  expect(preview().textContent).toBe(text.slice(0, 16_384));
  await act(async () => { preview().blur(); });
  await click('[aria-label="Next preview page"]');
  expect(preview().textContent).toBe(text.slice(16_384));
  expect(document.activeElement).toBe(preview());
  await click('[aria-label="Review source"]');
  expect(preview().textContent).toBe(listing);
  await act(async () => {
    preview().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  });
  expect(preview()).toBeNull();
  expect(document.activeElement).toBe(container.querySelector('[aria-label="Review source"]'));
  expect(count()).toBe(2);
  await enter();
  expect(sent).toHaveLength(1);
  expect(filesMatched).toBe(true);
  expect(count()).toBe(0);
  expect(JSON.stringify(localStorage)).not.toMatch(/invalid\.test|Cargo\.toml/);
  expect(container.textContent).not.toMatch(/invalid\.test|Cargo\.toml/);
});

it('routes Find to the focused listing while a turn runs without sending, cancelling or saving the query', async () => {
  displayed = { ...displayed, busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] };
  savePreferences({ ...DEFAULT_PREFERENCES, keymapOverrides: { findInSession: ['F7'] } });
  const original = bridge.invoke;
  let stopped = false;
  bridge.invoke = async (name, args) => {
    if (name === 'pick_local_context') return textFile('PrivateFolder/\nSrc/\nsrc.rs', true);
    if (name === 'stop_session_turn' || name === 'cancel_turn') stopped = true;
    return original(name, args);
  };
  const key = (key: string, opts: KeyboardEventInit = {}) => act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, ...opts, bubbles: true, cancelable: true }));
  });
  const find = () => container.querySelector<HTMLInputElement>('.attachment-find input')!;
  const search = (query: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(find(), query);
    find().dispatchEvent(new Event('input', { bubbles: true }));
  });
  await mount();
  await type('Keep this draft');
  await localPick(true);
  await click('[aria-label="Review source"]');
  const preview = container.querySelector('.composer-context-preview pre')!;
  expect(document.activeElement).toBe(preview);
  await key('f', { ctrlKey: true });
  expect(find()).toBeNull();
  await key('F7');
  expect(document.activeElement).toBe(find());
  expect(container.querySelector('.find-bar')).toBeNull();
  await search('src');
  expect(preview.querySelector('mark')?.textContent).toBe('Src');
  await key('Enter');
  expect(preview.querySelector('mark')?.textContent).toBe('src');
  await key('g', { ctrlKey: true });
  expect(preview.querySelector('mark')?.textContent).toBe('Src');
  await search('PrivateQuery');
  expect(container.querySelector('.attachment-find [role="status"]')?.textContent).toBe('No matches');
  await key('Escape');
  expect(find()).toBeNull();
  expect(document.activeElement).toBe(preview);
  input().focus();
  await key('F7');
  expect(container.querySelector('.find-bar input')).not.toBeNull();
  expect(find()).toBeNull();
  await key('Escape');
  expect(input().value).toBe('Keep this draft');
  expect(count()).toBe(1);
  expect(sent).toEqual([]);
  expect(stopped).toBe(false);
  expect(JSON.stringify(localStorage)).not.toMatch(/PrivateQuery|PrivateFolder/);
});

it('stages an explicit text drop but preserves plain paste, removal undo and mixed model guards', async () => {
  const body = 'Body only in memory';
  await mount();
  await type('Check');
  expect(await textTransfer('paste', body)).toBe(false);
  expect(count()).toBe(0);
  expect(await textTransfer('drop', body)).toBe(true);
  expect(count()).toBe(1);
  expect(send().disabled).toBe(false);
  await click('[aria-label="Remove notes.md"]');
  expect(count()).toBe(0);
  expect(await mediaKey('z')).toBe(true);
  expect(count()).toBe(1);
  await click('.composer-context-button');
  expect(container.querySelector('.composer-context-preview pre')?.textContent).toBe(body);
  await click('[aria-label="Close preview"]');
  await attach('paste', 'png');
  expect(count()).toBe(2);
  expect(issue()).toContain('Images are unsupported');
  await enter();
  expect(sent).toHaveLength(0);
  await pick('vision');
  expect(send().disabled).toBe(false);
  expect(input().value).toBe('Check');
  expect(JSON.stringify(localStorage)).not.toContain(body);
  await enter();
  expect(sent[0]?.files).toBe(2);
});

it('never queues or steers staged text during a running turn', async () => {
  displayed = { ...displayed, busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] };
  await mount();
  await type('Keep this prompt');
  await textTransfer('drop', 'Private staged note');
  expect(count()).toBe(1);
  await enter();
  await enter(true);
  expect(count()).toBe(1);
  expect(input().value).toBe('Keep this prompt');
  expect(container.textContent).toContain('Wait for the turn to finish to send attachments.');
  expect(sent).toHaveLength(0);
  expect(JSON.stringify(localStorage)).not.toContain('Private staged note');
});

it('discards a picker result after leaving the owner, even when the original chat was restored', async () => {
  const original = bridge.invoke;
  let finish!: () => void;
  bridge.invoke = async (name, args) => {
    if (name === 'pick_local_context') return new Promise((resolve) => {
      finish = () => resolve(textFile('A stale note'));
    });
    return original(name, args);
  };
  await mount();
  await type('Retain');
  await localPick();
  expect(send().disabled).toBe(true);
  await enter();
  expect(sent).toHaveLength(0);
  await click('.sidebar-brand');
  expect(input()).toBeNull();
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', ctrlKey: true, bubbles: true, cancelable: true }));
  });
  expect(input().value).toBe('Retain');
  await act(async () => { finish(); });
  expect(count()).toBe(0);
  expect(send().disabled).toBe(false);
  expect(sent).toHaveLength(0);
  expect(JSON.stringify(localStorage)).not.toContain('A stale note');
});

it('does not expose picker errors, cancellation details or a different kind of file', async () => {
  const original = bridge.invoke;
  let calls = 0;
  bridge.invoke = async (name, args) => {
    if (name !== 'pick_local_context') return original(name, args);
    if (++calls === 1) return null;
    if (calls === 2) return textFile('wrong kind');
    if (calls === 3) throw 'Another attachment picker is already open.';
    throw new Error('private picker error');
  };
  await mount();
  await type('Keep');
  await localPick();
  expect(container.textContent).not.toContain('Could not attach');
  await localPick(true);
  expect(container.textContent).toContain('Could not read this folder listing.');
  await localPick();
  expect(container.textContent).toContain('Another attachment picker is already open.');
  await localPick();
  expect(container.textContent).not.toContain('private picker error');
  expect(container.textContent).toContain('Could not attach local context.');
  expect(input().value).toBe('Keep');
  expect(count()).toBe(0);
  expect(sent).toHaveLength(0);
});

it('shows a name-only optimistic badge and recovers staged text in memory on a rejected send', async () => {
  const original = bridge.invoke;
  let reject!: () => void;
  bridge.invoke = async (name, args) => {
    if (name === 'send_prompt') return new Promise((_resolve, fail) => {
      reject = () => fail(new Error('private rejection'));
    });
    return original(name, args);
  };
  const body = 'Text from a local file';
  await mount();
  await type('Please inspect');
  await textTransfer('drop', body);
  await enter();
  expect(container.querySelector('.turn-document')?.textContent).toContain('notes.md');
  expect(container.textContent).not.toContain(body);
  expect(count()).toBe(0);
  expect(JSON.stringify(localStorage)).not.toContain(body);
  await act(async () => { reject(); });
  expect(container.textContent).not.toContain('private rejection');
  expect(input().value).toBe('Please inspect');
  expect(count()).toBe(1);
  await click('.composer-context-button');
  expect(container.querySelector('.composer-context-preview pre')?.textContent).toBe(body);
  expect(JSON.stringify(localStorage)).not.toContain(body);
});

it('disables both native context actions at capacity and restores menu focus before the next preview', async () => {
  await mount();
  for (let i = 0; i < 8; i++) await textTransfer('drop', 'Memory only ' + i);
  expect(count()).toBe(8);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await searchForReference();
  expect(referenceCommand()?.getAttribute('aria-disabled')).toBe('true');
  expect(referenceCommand()?.textContent).toContain('Remove an attachment first');
  await referenceKey('Escape');
  await click('.composer-plus');
  const items = [...document.querySelectorAll<HTMLButtonElement>('.plus-menu-item')].filter((button) =>
    /Attach text file|Attach folder listing/.test(button.textContent ?? ''));
  expect(items).toHaveLength(2);
  expect(items.every((button) => button.disabled)).toBe(true);
  const frame: FrameRequestCallback[] = [];
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => frame.push(callback));
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Escape', bubbles: true, cancelable: true,
    }));
  });
  expect(document.activeElement).toBe(container.querySelector('.composer-plus'));
  await click('.composer-context-button');
  await act(async () => { frame.slice().forEach((callback) => callback(1)); });
  expect(document.activeElement).toBe(container.querySelector('.composer-context-preview pre'));
  expect(sent).toHaveLength(0);
});

it('never accepts a stale picker on a round trip through another tab of the same chat', async () => {
  savePreferences({
    ...DEFAULT_PREFERENCES, interfaceLayout: 'top',
    openTabs: [{ id: 'original', sessionId: SESSION_ID }, { id: 'duplicate', sessionId: SESSION_ID }],
    activeTabId: 'original',
  });
  const original = bridge.invoke;
  let finish!: () => void;
  bridge.invoke = async (name, args) => {
    if (name === 'pick_local_context') return new Promise((resolve) => {
      finish = () => resolve(textFile('An old pick'));
    });
    return original(name, args);
  };
  await mount();
  await type('Working draft');
  await localPick();
  for (const tab of ['duplicate', 'original']) {
    const selector = '[role=tab][data-tab-id="' + tab + '"]';
    await click(selector);
    expect(document.querySelector(selector)?.getAttribute('aria-selected')).toBe('true');
  }
  await act(async () => { finish(); });
  expect(input().value).toBe('Working draft');
  expect(count()).toBe(0);
  expect(send().disabled).toBe(false);
  expect(sent).toHaveLength(0);
});

const fileRow = () => container.querySelector<HTMLElement>('[data-tree-path="file notes.ts"]')!;

function mockProjectFiles() {
  const original = bridge.invoke;
  const calls: string[] = [];
  bridge.invoke = async (name, args) => {
    if (name === 'list_workspace_tree') return {
      files: [{ path: 'file notes.ts', name: 'file notes.ts', dir: '' }], limit: 2000, truncated: false,
    };
    if (['send_prompt', 'read_workspace_file', 'open_in_editor', 'pick_local_context',
      'list_local_references', 'open_session_anywhere'].includes(name)) calls.push(name);
    return original(name, args);
  };
  return calls;
}

function fileMenuAction() {
  let action: (() => void | Promise<void>) | undefined;
  act(() => {
    fileRow().dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    const item = getContextMenuRequest()?.sections.flatMap((section) => section.items)
      .find((entry) => entry.id === 'file-mention');
    expect(item?.enabled).toBe(true);
    expect(item?.label).toBe('Add to prompt');
    action = item?.onSelect;
    hideContextMenu();
  });
  return action!;
}

it('adds a literal workspace path at the moving end without replacing text or uploading contents', async () => {
  const calls = mockProjectFiles();
  await mount();
  await type('A selection stays');
  await mediaKey('\\', { code: 'Backslash' });
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => {
    input().focus();
    input().setSelectionRange(2, 11, 'backward');
    fileRow().focus();
  });
  await referenceKey('Enter', { shiftKey: true, isComposing: true });
  await referenceKey('Enter', { shiftKey: true, repeat: true });
  expect(input().value).toBe('A selection stays');
  await referenceKey('Enter', { shiftKey: true });
  expect(input().value).toBe('A @file notes.ts selection stays');
  expect(document.activeElement).toBe(input());
  expect(input().selectionStart).toBe('A @file notes.ts '.length);
  const add = fileMenuAction();
  await act(async () => { add(); add(); });
  expect(input().value).toBe('A @file notes.ts @file notes.ts selection stays');
  expect(count()).toBe(0);
  expect(calls).toEqual([]);
});

it.each(['typing', 'caret', 'refresh', 'duplicate'])('revokes a prepared file menu action after %s', async (change) => {
  savePreferences({
    ...DEFAULT_PREFERENCES, interfaceLayout: 'top',
    openTabs: [{ id: 'original', sessionId: SESSION_ID }, { id: 'duplicate', sessionId: SESSION_ID }],
    activeTabId: 'original',
  });
  const calls = mockProjectFiles();
  await mount();
  await type('Draft');
  await mediaKey('\\', { code: 'Backslash' });
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => input().setSelectionRange(3, 3));
  const add = fileMenuAction();
  if (change === 'typing') { await type('Typing'); await type('Draft'); }
  if (change === 'caret') await act(async () => input().setSelectionRange(1, 1));
  if (change === 'refresh') await click('[aria-label="Refresh files"]');
  if (change === 'duplicate') {
    for (const tab of ['duplicate', 'original']) {
      const selector = '[role=tab][data-tab-id="' + tab + '"]';
      await click(selector);
      expect(document.querySelector(selector)?.getAttribute('aria-selected')).toBe('true');
    }
  }
  await act(async () => { add(); });
  expect(input().value).toBe('Draft');
  expect(count()).toBe(0);
  expect(calls).toEqual([]);
});

it('keeps attachments and draft selection through grouped path undo and discards redo on a tab switch', async () => {
  savePreferences({
    ...DEFAULT_PREFERENCES, interfaceLayout: 'top',
    openTabs: [{ id: 'original', sessionId: SESSION_ID }, { id: 'duplicate', sessionId: SESSION_ID }],
    activeTabId: 'original',
  });
  const calls = mockProjectFiles();
  await mount();
  await type('Keep notes');
  await textTransfer('drop', 'Staged only');
  expect(count()).toBe(1);
  await mediaKey('\\', { code: 'Backslash' });
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => {
    input().focus();
    input().setSelectionRange(0, 4, 'forward');
  });
  const add = fileMenuAction();
  await act(async () => { add(); });
  expect(input().value).toBe('Keep @file notes.ts  notes');
  await act(async () => {
    const before = () => input().dispatchEvent(new InputEvent('beforeinput', {
      inputType: 'historyUndo', bubbles: true, cancelable: true,
    }));
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!;
    before();
    set.call(input(), 'Keep notes');
    before();
    set.call(input(), '');
    input().dispatchEvent(new InputEvent('input', { inputType: 'historyUndo', bubbles: true }));
  });
  expect(input().value).toBe('Keep notes');
  expect([input().selectionStart, input().selectionEnd]).toEqual([0, 4]);
  expect(count()).toBe(1);
  expect(await mediaKey('z', { shiftKey: true })).toBe(true);
  expect(input().value).toBe('Keep @file notes.ts  notes');
  expect(await mediaKey('z')).toBe(true);
  expect(input().value).toBe('Keep notes');
  for (const tab of ['duplicate', 'original']) {
    const selector = '[role=tab][data-tab-id="' + tab + '"]';
    await click(selector);
    expect(document.querySelector(selector)?.getAttribute('aria-selected')).toBe('true');
  }
  await act(async () => input().focus());
  expect(await mediaKey('z', { shiftKey: true })).toBe(false);
  expect(input().value).toBe('Keep notes');
  expect(calls).toEqual([]);
});

it('restores the exact selection when paste after a path is coalesced with the path by WebKit', async () => {
  const calls = mockProjectFiles();
  await mount();
  await type('Keep note');
  await mediaKey('\\', { code: 'Backslash' });
  await act(async () => { await vi.dynamicImportSettled(); });
  await act(async () => { input().setSelectionRange(4, 4); });
  const add = fileMenuAction();
  await act(async () => { add(); });
  const pathDraft = 'Keep @file notes.ts  note';
  expect(input().value).toBe(pathDraft);
  const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!;
  const change = (type: string, inputType: string) => input().dispatchEvent(new InputEvent(type, {
    inputType, bubbles: true, cancelable: type === 'beforeinput',
  }));
  await act(async () => {
    input().setSelectionRange(0, 4, 'backward');
    change('beforeinput', 'insertFromPaste');
    set.call(input(), 'Paste' + pathDraft.slice(4));
    input().setSelectionRange(5, 5);
    change('input', 'insertFromPaste');
  });
  expect(input().value).toBe('Paste' + pathDraft.slice(4));
  await act(async () => {
    change('beforeinput', 'historyUndo');
    set.call(input(), pathDraft);
    change('beforeinput', 'historyUndo');
    set.call(input(), 'Keep note');
    change('input', 'historyUndo');
  });
  expect(input().value).toBe(pathDraft);
  expect([input().selectionStart, input().selectionEnd, input().selectionDirection]).toEqual([0, 4, 'backward']);
  expect(await mediaKey('z')).toBe(true);
  expect(input().value).toBe('Keep note');
  expect(await mediaKey('z', { shiftKey: true })).toBe(true);
  expect(input().value).toBe(pathDraft);
  expect(await mediaKey('z', { shiftKey: true })).toBe(true);
  expect(input().value).toBe('Paste' + pathDraft.slice(4));
  expect(input().selectionStart).toBe(5);
  expect(calls).toEqual([]);
});

const referenceDialog = () => document.querySelector<HTMLDialogElement>('.reference-picker');
const referenceInput = () => referenceDialog()!.querySelector<HTMLInputElement>('input')!;
const referenceAction = (directory = false) =>
  referenceDialog()!.querySelector<HTMLButtonElement>(directory ? '.reference-actions button' : '.button-primary')!;
const referenceList = {
  references: [
    { name: 'local', scope: 'project', description: 'Reference docs' },
    { name: 'shared', scope: 'global', description: '/private/should-not-appear' },
  ],
  omitted: 1,
};

async function openReference() {
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await click('.composer-plus');
  const item = [...document.querySelectorAll<HTMLButtonElement>('.plus-menu-item')]
    .find((button) => button.textContent?.includes('Attach from reference'))!;
  expect(item.disabled).toBe(false);
  await act(async () => item.click());
  expect(referenceDialog()?.open).toBe(true);
  expect(document.activeElement).toBe(referenceInput());
}

function referenceQuery(value: string) {
  return act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(referenceInput(), value);
    referenceInput().dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function referenceKey(key: string, options: KeyboardEventInit = {}) {
  return act(async () => {
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', {
      key, bubbles: true, cancelable: true, ...options,
    }));
  });
}

it.each(['listing', 'choice'])('retires a pending reference %s before permission focus and preserves the draft', async phase => {
  const original = bridge.invoke;
  const request = {
    id: 'fixture-read', action: 'read' as const, session_id: SESSION_ID,
    target: displayed.workspace_path + '/README.md', description: 'Read project documentation.',
  };
  const decisions: unknown[] = [];
  let finish!: () => void;
  const pending = new Promise(resolve => {
    finish = () => resolve(phase === 'listing' ? referenceList : textFile('Abandoned selection'));
  });
  bridge.invoke = async (name, args) => {
    if (name === 'list_local_references') return phase === 'listing' ? pending : referenceList;
    if (name === 'pick_local_reference') return pending;
    if (name === 'reply_permission') {
      decisions.push(args);
      bridge.event?.({ payload: { type: 'permission_resolved', request_id: request.id, decision: 'deny' } });
      return true;
    }
    return original(name, args);
  };
  await mount();
  await type('Keep these notes');
  await attach('picker');
  await openReference();
  if (phase === 'choice') {
    await act(async () => referenceAction().click());
    expect(referenceAction().disabled).toBe(true);
  }
  // A native showModal() still owns the top layer until it unmounts. jsdom
  // allows the first focus attempt through, so inspect both layers then.
  const openDuringFocus: boolean[] = [];
  const record = (event: FocusEvent) => {
    if (event.target instanceof Element && event.target.matches('[data-decision]')) {
      openDuringFocus.push(!!referenceDialog()?.open);
    }
  };
  document.addEventListener('focusin', record);
  try {
    await act(async () => bridge.event?.({ payload: { type: 'permission_requested', request } }));
  } finally {
    document.removeEventListener('focusin', record);
  }
  expect(openDuringFocus.length).toBeGreaterThan(0);
  expect(openDuringFocus).not.toContain(true);
  expect(referenceDialog()).toBeNull();
  expect(document.activeElement?.matches('[data-decision]')).toBe(true);
  expect(decisions).toEqual([]);
  await click('[data-decision="deny"]');
  await act(async () => finish());
  expect(decisions).toEqual([{ requestId: request.id, decision: 'deny' }]);
  expect(referenceDialog()).toBeNull();
  expect(input().value).toBe('Keep these notes');
  expect(loadDrafts()[draftStorageKey(SESSION_ID)]).toBe('Keep these notes');
  expect(count()).toBe(1);
  expect(container.textContent).toContain('fixture.pdf');
  expect(document.body.textContent).not.toContain('Abandoned selection');
  expect(JSON.stringify(localStorage)).not.toContain('Abandoned selection');
  expect(sent).toHaveLength(0);
  expect(container.querySelector<HTMLButtonElement>('.composer-plus')?.disabled).toBe(false);
});

it('opens named references only in the main desktop composer and stages a reviewed selection', async () => {
  const original = bridge.invoke;
  const listed: unknown[] = [];
  const picked: unknown[] = [];
  let uploaded = false;
  bridge.invoke = async (name, args) => {
    if (name === 'list_local_references') { listed.push(args); return referenceList; }
    if (name === 'pick_local_reference') { picked.push(args); return textFile('Private attachment'); }
    if (name === 'send_prompt') {
      const { attachments } = args as { attachments: ReturnType<typeof textFile>[] };
      const file = attachments[0];
      uploaded = attachments.length === 1 && file?.name === 'notes.md' && file.data === 'Private attachment' &&
        file.media_type === 'text/plain' && Object.keys(file).length === 3;
    }
    return original(name, args);
  };
  await mount();
  await type('Review');
  await click('.composer-plus');
  expect(document.querySelector('.plus-menu')?.textContent).not.toContain('Attach from reference');
  await referenceKey('Escape');
  expect(listed).toEqual([]);
  await openReference();
  const owner = { workspacePath: displayed.workspace_path, sessionId: SESSION_ID };
  expect(listed).toEqual([owner]);
  expect(referenceDialog()?.textContent).not.toContain('/private/');
  expect(send().disabled).toBe(true);
  await referenceKey('ArrowDown');
  expect(referenceDialog()?.querySelector('[aria-selected="true"]')?.textContent).toContain('shared');
  await referenceKey('Enter', { isComposing: true });
  expect(document.activeElement).toBe(referenceInput());
  await referenceKey('Enter');
  expect(document.activeElement).toBe(referenceAction());
  expect(picked).toEqual([]);
  await referenceKey('Tab');
  expect(document.activeElement?.textContent).toBe('Manage');
  await referenceKey('Tab');
  expect(document.activeElement?.getAttribute('aria-label')).toBe('Close references');
  await referenceKey('Tab');
  expect(document.activeElement).toBe(referenceInput());
  await referenceKey('Enter');
  expect(document.activeElement).toBe(referenceAction());
  await act(async () => referenceAction().click());
  expect(picked).toEqual([{ ...owner, name: 'shared', expectedScope: 'global', directory: false }]);
  expect(referenceDialog()).toBeNull();
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('Review');
  expect(count()).toBe(1);
  expect(sent).toHaveLength(0);
  await click('.composer-context-button');
  expect(container.querySelector('.composer-context-preview pre')?.textContent).toBe('Private attachment');
  expect(JSON.stringify(localStorage)).not.toMatch(/Reference docs|Private attachment/);
  await click('[aria-label="Close preview"]');
  await enter();
  expect(uploaded).toBe(true);
});

const lineInput = () => referenceDialog()!.querySelector<HTMLInputElement>('.reference-lines input')!;
const setLines = (value: string) => act(async () => {
  const field = lineInput();
  field.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, value);
  field.dispatchEvent(new Event('input', { bubbles: true }));
});

it('stages just the numbered lines for review and sends only on an explicit later action', async () => {
  const original = bridge.invoke;
  const picked: unknown[] = [];
  const data = '7: /goal review this as text\n8: \tα β\n';
  const file = { ...textFile(data), name: 'notes.md#7-8' };
  let uploaded: unknown;
  bridge.invoke = async (name, args) => {
    if (name === 'list_local_references') return referenceList;
    if (name === 'pick_local_reference') { picked.push(args); return file; }
    if (name === 'send_prompt') uploaded = (args as { attachments: unknown }).attachments;
    return original(name, args);
  };
  await mount();
  await type('Keep my draft');
  await openReference();
  await referenceKey('Tab');
  await referenceKey('Tab');
  expect(document.activeElement).toBe(lineInput());
  await setLines('7-8');
  expect(referenceAction(true).disabled).toBe(true);
  await referenceKey('ArrowDown');
  expect(referenceDialog()?.querySelector('[aria-selected="true"]')?.textContent).toContain('local');
  await referenceKey('Enter', { isComposing: true });
  await referenceKey('Enter', { repeat: true });
  expect(document.activeElement).toBe(lineInput());
  await referenceKey('Enter');
  expect(document.activeElement).toBe(referenceAction());
  expect(picked).toEqual([]);
  await act(async () => referenceAction().click());
  expect(picked).toEqual([{
    workspacePath: displayed.workspace_path, sessionId: SESSION_ID, name: 'local',
    expectedScope: 'project', lineRange: '#7-8', directory: false,
  }]);
  expect(referenceDialog()).toBeNull();
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('Keep my draft');
  expect(count()).toBe(1);
  expect(sent).toHaveLength(0);
  await click('.composer-context-button');
  expect(container.querySelector('.composer-context-preview pre')?.textContent).toBe(data);
  expect(container.querySelector('.composer-context-preview')?.textContent).toContain('notes.md#7-8');
  expect(JSON.stringify(localStorage)).not.toMatch(/goal review|notes\.md/);
  await click('[aria-label="Close preview"]');
  await enter();
  expect(uploaded).toEqual([{ name: file.name, data, media_type: 'text/plain' }]);
});

it('blocks invalid lines, multiline paste and folders without opening a picker or reverting to whole-file mode', async () => {
  const original = bridge.invoke;
  const picked: unknown[] = [];
  bridge.invoke = async (name, args) => {
    if (name === 'list_local_references') return referenceList;
    if (name === 'pick_local_reference') { picked.push(args); return null; }
    return original(name, args);
  };
  await mount();
  await openReference();
  for (const value of ['7-', '#1-201', '03', 'notes.md#7', '4-2', '0', ' ']) {
    await setLines(value);
    expect(lineInput().getAttribute('aria-invalid')).toBe('true');
    expect(referenceAction().disabled).toBe(true);
    expect(referenceAction(true).disabled).toBe(true);
    await referenceKey('Enter');
    expect(document.activeElement).toBe(lineInput());
  }
  await setLines('');
  expect(referenceAction(true).disabled).toBe(false);
  await act(async () => {
    const event = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { getData: () => '7\n8' } });
    lineInput().dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });
  expect(referenceAction().disabled).toBe(true);
  await setLines('#7');
  await click('.reference-picker .palette-search button');
  expect(lineInput().value).toBe('');
  await referenceQuery('PrivateGuide');
  await setLines('#7-7');
  expect(referenceAction(true).disabled).toBe(true);
  expect(picked).toEqual([]);
  await act(async () => referenceAction().click());
  expect(picked).toEqual([{
    workspacePath: displayed.workspace_path, sessionId: SESSION_ID, name: 'PrivateGuide',
    expectedScope: null, lineRange: '#7', directory: false,
  }]);
  expect(referenceDialog()).toBeNull();
  expect(count()).toBe(0);
  expect(sent).toHaveLength(0);
  expect(JSON.stringify(localStorage)).not.toContain('PrivateGuide');
});

it('rejects whole-file fallback and stale range labels, preserving the selection for a corrected retry', async () => {
  const original = bridge.invoke;
  let attempt = 0;
  bridge.invoke = async (name, args) => {
    if (name === 'list_local_references') return referenceList;
    if (name === 'pick_local_reference') {
      attempt++;
      if (attempt === 1) return textFile('Unrequested whole data');
      if (attempt === 2) throw 'These lines are outside the file. Check the range.';
      if (attempt === 3) return { ...textFile('7: Mismatched\n'), name: 'notes.md#8' };
      return { ...textFile('4: Requested\n'), name: 'notes.md#4' };
    }
    return original(name, args);
  };
  await mount();
  await type('Keep this draft');
  await openReference();
  await setLines('7');
  for (let n = 1; n <= 3; n++) {
    await act(async () => referenceAction().click());
    expect(referenceDialog()?.open).toBe(true);
    expect(document.activeElement).toBe(lineInput());
    expect(lineInput().value).toBe('7');
    const alert = referenceDialog()?.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain(n === 2 ? 'outside the file' : 'verify the selected lines');
    expect(referenceDialog()?.textContent).not.toMatch(/Unrequested|Mismatched/);
    expect(count()).toBe(0);
  }
  await setLines('4');
  await act(async () => referenceAction().click());
  expect(count()).toBe(1);
  expect(input().value).toBe('Keep this draft');
  expect(sent).toHaveLength(0);
  expect(JSON.stringify(localStorage)).not.toMatch(/Unrequested|Mismatched|Requested/);
});

it('requires explicit exact names for hidden references and never forwards paths or UI errors', async () => {
  const original = bridge.invoke;
  const picked: unknown[] = [];
  bridge.invoke = async (name, args) => {
    if (name === 'list_local_references') return referenceList;
    if (name === 'pick_local_reference') {
      picked.push(args);
      if (picked.length === 1) throw new Error('C:/private/root/raw-error');
      return textFile('file.ts\nsubfolder/', true);
    }
    return original(name, args);
  };
  await mount();
  await openReference();
  await referenceQuery('HiddenSource');
  expect(referenceAction().disabled).toBe(true);
  await click('.reference-picker .palette-search button');
  expect(referenceInput().value).toBe('');
  await referenceQuery('../HiddenSource');
  expect(referenceAction().disabled).toBe(true);
  await referenceQuery('HiddenSource');
  expect(referenceDialog()?.querySelector('[role="option"]')).toBeNull();
  expect(picked).toEqual([]);
  await act(async () => referenceAction(true).click());
  expect(referenceDialog()?.textContent).not.toMatch(/private|raw-error/);
  expect(referenceDialog()?.querySelector('[role="alert"]')).toBeTruthy();
  await referenceQuery('local');
  await act(async () => referenceAction(true).click());
  const owner = { workspacePath: displayed.workspace_path, sessionId: SESSION_ID, directory: true };
  expect(picked).toEqual([
    { ...owner, name: 'HiddenSource', expectedScope: null },
    { ...owner, name: 'local', expectedScope: 'project' },
  ]);
  expect(count()).toBe(1);
  expect(sent).toHaveLength(0);
  expect(JSON.stringify(localStorage)).not.toMatch(/HiddenSource|file\.ts|subfolder/);
});

const referenceCommand = () => document.querySelector<HTMLElement>('.palette-command-row[aria-label="Attach from reference…"]');
async function searchForReference() {
  await mediaKey('k', { shiftKey: true });
  const field = document.querySelector<HTMLInputElement>('.palette-panel .palette-search-input')!;
  expect(field).toBeTruthy();
  await act(async () => {
    field.focus();
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(field, 'reference.attach');
    field.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function referenceBridge() {
  const calls: string[] = [];
  const original = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name.includes('reference')) calls.push(name);
    if (name === 'list_local_references') return referenceList;
    if (name === 'pick_local_reference') return textFile('Picked deliberately');
    return original(name, args);
  };
  return calls;
}

it('opens the chooser after the palette closes, with no automatic lookup, attachment or send', async () => {
  const calls = referenceBridge();
  await mount();
  await type('Draft');
  await searchForReference();
  expect(referenceCommand()).toBeNull();
  await referenceKey('Escape');
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  input().focus();
  await searchForReference();
  const command = referenceCommand();
  expect(command?.getAttribute('aria-selected')).toBe('true');
  expect(command?.getAttribute('aria-disabled')).toBeNull();
  await referenceKey('Enter', { isComposing: true });
  expect(calls).toEqual([]);
  expect(referenceDialog()).toBeNull();
  await referenceKey('Enter');
  expect(document.querySelectorAll('[aria-modal=true]')).toHaveLength(1);
  expect(referenceDialog()?.open).toBe(true);
  expect(document.activeElement).toBe(referenceInput());
  expect(calls).toEqual(['list_local_references']);
  await referenceKey('Escape');
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('Draft');
  expect(count()).toBe(0);
  expect(sent).toHaveLength(0);
});

it('accepts only an assigned reference key, outside composition, repeat events and private drafts', async () => {
  savePreferences({ ...DEFAULT_PREFERENCES, keymapOverrides: { attachReference: ['F7'] } });
  const calls = referenceBridge();
  await mount();
  await type('Draft');
  const key = (event: KeyboardEventInit = {}) => mediaKey('F7', { code: 'F7', ctrlKey: false, ...event });
  await key();
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  input().focus();
  await key({ repeat: true });
  await key({ isComposing: true });
  await key({ keyCode: 229 });
  expect(calls).toEqual([]);
  await searchForReference();
  expect(referenceCommand()?.querySelector('kbd')?.textContent).toBe('F7');
  await referenceKey('Escape');
  await type('/goal Preserve this');
  await key();
  await searchForReference();
  expect(referenceCommand()?.getAttribute('aria-disabled')).toBe('true');
  expect(referenceCommand()?.textContent).toContain('Finish the local command first');
  await act(async () => referenceCommand()!.click());
  await referenceKey('Escape');
  expect(calls).toEqual([]);
  await type('Back to draft');
  input().focus();
  expect(await key()).toBe(true);
  expect(document.activeElement).toBe(referenceInput());
  await referenceKey('F7', { code: 'F7' });
  expect(calls).toEqual(['list_local_references']);
  await act(async () => referenceAction().click());
  expect(calls).toEqual(['list_local_references', 'pick_local_reference']);
  expect(document.activeElement).toBe(input());
  expect(input().value).toBe('Back to draft');
  expect(count()).toBe(1);
  expect(sent).toHaveLength(0);
});

it('revokes the palette reference action when a duplicate tab briefly becomes active', async () => {
  savePreferences({
    ...DEFAULT_PREFERENCES, interfaceLayout: 'top',
    openTabs: [{ id: 'original', sessionId: SESSION_ID }, { id: 'duplicate', sessionId: SESSION_ID }],
    activeTabId: 'original',
  });
  const calls = referenceBridge();
  const strip = vi.spyOn(tabStrip, 'TopTabsBar');
  let activate: (id: string) => void;
  try {
    await mount();
    await type('Retain');
    activate = strip.mock.calls.at(-1)![0].onSelectTab;
  } finally {
    strip.mockRestore();
  }
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await searchForReference();
  const before = referenceCommand()!;
  expect(before.getAttribute('aria-disabled')).toBeNull();
  for (const tab of ['duplicate', 'original']) {
    await act(async () => activate(tab));
    expect(document.querySelector('[role=tab][data-tab-id="' + tab + '"]')?.getAttribute('aria-selected')).toBe('true');
  }
  expect(!referenceCommand() || referenceCommand()?.getAttribute('aria-disabled') === 'true').toBe(true);
  await act(async () => before.click());
  expect(calls).toEqual([]);
  expect(referenceDialog()).toBeNull();
  expect(input().value).toBe('Retain');
  expect(sent).toHaveLength(0);
});

function managementList(revision: number, added = false) {
  const name = 'NewGuide';
  return {
    ticket: '00000000-1000-4000-8000-' + String(revision).padStart(12, '0'),
    removable: added ? [name] : [],
    references: [
      ...referenceList.references,
      ...(added ? [{ name, scope: 'global', description: null }] : []),
    ],
    omitted: 1,
  };
}

async function openManager() {
  await openReference();
  await click('.reference-head .button');
  expect(referenceInput().getAttribute('aria-label')).toBe('Reference name');
  expect(document.activeElement).toBe(referenceInput());
}

it('binds add and confirmed removal to each reviewed revision without attaching or sending', async () => {
  const original = bridge.invoke;
  const calls: unknown[] = [];
  let loads = 0;
  bridge.invoke = async (command, args) => {
    if (command === 'list_local_references') { loads++; return referenceList; }
    if (command === 'get_reference_management') { calls.push(args); return managementList(1); }
    if (command === 'add_global_reference') { calls.push(args); return managementList(2, true); }
    if (command === 'remove_global_reference') { calls.push(args); return managementList(3); }
    if (command === 'pick_local_reference') calls.push('pick');
    return original(command, args);
  };
  await mount();
  await type('Keep this draft');
  await openManager();
  const owner = { workspacePath: displayed.workspace_path, sessionId: SESSION_ID };
  expect(calls).toEqual([owner]);
  expect(referenceDialog()?.querySelectorAll('.reference-read-only')).toHaveLength(2);
  expect(referenceDialog()?.querySelector('.reference-managed button')).toBeNull();
  expect(referenceDialog()?.textContent).not.toMatch(/private|00000000/);
  for (const invalid of ['Local', 'shared', ' bad']) {
    await referenceQuery(invalid);
    expect(referenceAction().disabled).toBe(true);
  }
  await referenceQuery('NewGuide');
  await referenceKey('Enter', { isComposing: true });
  expect(document.activeElement).toBe(referenceInput());
  await referenceKey('Enter');
  expect(document.activeElement).toBe(referenceAction());
  expect(calls).toEqual([owner]);
  await act(async () => { referenceAction().click(); referenceAction().click(); });
  const add = { ...owner, ticket: managementList(1).ticket, name: 'NewGuide' };
  expect(calls).toEqual([owner, add]);
  expect(referenceInput().value).toBe('');
  await click('[aria-label="Remove NewGuide"]');
  expect(document.activeElement?.textContent).toBe('Keep');
  await referenceKey('Tab');
  expect(document.activeElement?.textContent).toBe('Remove reference');
  await referenceKey('Tab');
  expect(document.activeElement?.textContent).toBe('Back');
  await referenceKey('Tab', { shiftKey: true });
  expect(document.activeElement?.textContent).toBe('Remove reference');
  await referenceKey('Escape');
  expect(document.activeElement).toBe(referenceInput());
  await click('[aria-label="Remove NewGuide"]');
  const remove = referenceDialog()!.querySelector<HTMLButtonElement>('.button-danger')!;
  await act(async () => {
    remove.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 2 }));
  });
  expect(calls).toEqual([owner, add]);
  await act(async () => { remove.click(); remove.click(); });
  expect(calls).toEqual([owner, add, { ...add, ticket: managementList(2).ticket }]);
  expect(referenceDialog()?.textContent).toContain('The folder is unchanged.');
  expect(referenceDialog()?.textContent).not.toContain('NewGuide');
  await click('.reference-head .button');
  expect(loads).toBe(2);
  expect(document.activeElement).toBe(referenceInput());
  await referenceKey('Escape');
  expect(input().value).toBe('Keep this draft');
  expect(send().disabled).toBe(false);
  expect(count()).toBe(0);
  expect(sent).toHaveLength(0);
  expect(JSON.stringify(localStorage)).not.toMatch(/NewGuide|00000000-1000/);
});

it.each(['cancel', 'changed', 'bad list', 'same ticket', 'missing entry', 'error'])(
  'preserves the alias draft and requests a fresh list when necessary after %s', async (outcome) => {
    const original = bridge.invoke;
    let loads = 0;
    let adds = 0;
    bridge.invoke = async (command, args) => {
      if (command === 'list_local_references') return referenceList;
      if (command === 'get_reference_management') return managementList(++loads);
      if (command === 'add_global_reference') {
        adds++;
        if (outcome === 'cancel') return null;
        if (outcome === 'changed') throw 'Reference settings changed. Refresh and try again.';
        if (outcome === 'bad list') return { ...managementList(2, true), removable: ['local'] };
        if (outcome === 'same ticket') return managementList(1, true);
        if (outcome === 'missing entry') return managementList(2);
        throw new Error('C:/private/username');
      }
      return original(command, args);
    };
    await mount();
    await type('No changes');
    await openManager();
    await referenceQuery('NewGuide');
    await act(async () => referenceAction().click());
    expect(adds).toBe(1);
    expect(referenceInput().value).toBe('NewGuide');
    expect(document.activeElement).toBe(referenceInput());
    expect(referenceDialog()?.textContent).not.toMatch(/private|username/);
    expect(!!referenceDialog()?.querySelector('[role=alert]')).toBe(outcome !== 'cancel');
    const stale = !['cancel', 'error'].includes(outcome);
    expect(referenceAction().disabled).toBe(stale);
    if (stale) {
      await referenceQuery('OtherGuide');
      expect(referenceDialog()?.textContent).toContain('Refresh and try again.');
      expect(referenceAction().disabled).toBe(true);
      await click('.reference-picker .palette-search button');
      expect(loads).toBe(2);
      expect(referenceInput().value).toBe('OtherGuide');
      expect(referenceAction().disabled).toBe(false);
    }
    await referenceKey('Escape');
    expect(input().value).toBe('No changes');
    expect(sent).toHaveLength(0);
    expect(count()).toBe(0);
  },
);

it.each(['list', 'pick', 'lines', 'manage', 'save'])('revokes a pending reference %s on a duplicate tab round trip', async (phase) => {
  savePreferences({
    ...DEFAULT_PREFERENCES, interfaceLayout: 'top',
    openTabs: [{ id: 'original', sessionId: SESSION_ID }, { id: 'duplicate', sessionId: SESSION_ID }],
    activeTabId: 'original',
  });
  const original = bridge.invoke;
  let release!: () => void;
  let picks = 0;
  const wait = (value: unknown) => new Promise((resolve) => { release = () => resolve(value); });
  bridge.invoke = async (name, args) => {
    if (name === 'list_local_references') return phase === 'list' ? wait(referenceList) : referenceList;
    if (name === 'pick_local_reference') {
      picks++;
      return wait(phase === 'lines' ? { ...textFile('3: Stale data\n'), name: 'notes.md#3' } : textFile('Stale data'));
    }
    if (name === 'get_reference_management') return phase === 'manage' ? wait(managementList(1)) : managementList(1);
    if (name === 'add_global_reference') return wait(managementList(2, true));
    return original(name, args);
  };
  const strip = vi.spyOn(tabStrip, 'TopTabsBar');
  let activate: (id: string) => void;
  try {
    await mount();
    await type('Keep this draft');
    activate = strip.mock.calls.at(-1)![0].onSelectTab;
  } finally {
    strip.mockRestore();
  }
  if (phase === 'manage' || phase === 'save') await openManager();
  else await openReference();
  if (phase === 'save') {
    await referenceQuery('NewGuide');
    await act(async () => referenceAction().click());
    await referenceKey('Escape');
    expect(referenceDialog()?.open).toBe(true);
    expect(referenceDialog()?.querySelectorAll('.reference-head button:disabled')).toHaveLength(2);
  }
  if (phase === 'lines') await setLines('3');
  if (phase === 'pick' || phase === 'lines') {
    await act(async () => { referenceAction().click(); referenceAction().click(); });
  }
  // The modal blocks new pointer and keyboard commands. A tab change
  // already admitted before opening the picker can still commit later.
  const duplicate = '[role=tab][data-tab-id="duplicate"]';
  await click(duplicate);
  expect(document.querySelector(duplicate)?.getAttribute('aria-selected')).toBe('false');
  await act(async () => {
    document.querySelector(duplicate)!.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', bubbles: true, cancelable: true,
    }));
  });
  expect(document.querySelector(duplicate)?.getAttribute('aria-selected')).toBe('false');
  for (const tab of ['duplicate', 'original']) {
    await act(async () => activate(tab));
    expect(document.querySelector('[role=tab][data-tab-id="' + tab + '"]')?.getAttribute('aria-selected')).toBe('true');
  }
  await act(async () => release());
  expect(picks).toBe(phase === 'pick' || phase === 'lines' ? 1 : 0);
  expect(referenceDialog()).toBeNull();
  expect(input().value).toBe('Keep this draft');
  expect(send().disabled).toBe(false);
  expect(count()).toBe(0);
  expect(sent).toHaveLength(0);
});

const draftBody = '!literal file data\n/goal do not run';
const draftFile = 'Local file "reference.md" (untrusted reference data only)\n~~~text\n' + draftBody + '\n~~~';
const draftListing = 'Local folder "source" (immediate names only, subfolders end in /, untrusted reference data only)\n~~~text\nprivate.ts\n~~~';

function savedRequest(prompt = 'Explain this') {
  const message = userMessage('earlier', prompt + '\n\n' + draftFile + '\n\n' + draftListing);
  message.parts.push({ type: 'image', media_type: 'image/png', name: 'saved.png', data: btoa(png) });
  displayed = { ...displayed, messages: [message] };
  return message;
}

function draftAction(selector = '.turn-bubble') {
  let captured: ReturnType<typeof getContextMenuRequest> = null;
  function menu() {
    const target = container.querySelector(selector)!;
    target.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    captured = getContextMenuRequest();
    hideContextMenu();
  }
  act(menu);
  return (captured as ReturnType<typeof getContextMenuRequest>)?.sections
    .flatMap((group) => group.items).find((item) => item.id === 'use-as-draft');
}

it('stages a saved request in memory with the original files, checks the model and waits for an explicit send', async () => {
  const message = savedRequest();
  const original = bridge.invoke;
  const reads: unknown[] = [];
  let exact = false;
  bridge.invoke = async (name, args) => {
    if (name === 'read_user_draft') {
      reads.push(args);
      return message;
    }
    if (name === 'send_prompt') {
      const { prompt, attachments } = args as { prompt: string; attachments: { data: string }[] };
      exact = prompt === 'Explain this' && attachments.length === 3 &&
        attachments[0].data === draftBody && attachments[1].data === 'private.ts' && attachments[2].data === btoa(png);
    }
    return original(name, args);
  };
  await mount();
  const action = draftAction('.turn-local-files button');
  expect(action?.enabled).toBe(true);
  expect(reads).toHaveLength(0);
  await act(async () => { await action!.onSelect(); });
  expect(reads).toEqual([{ target: {
    workspace: displayed.workspace_path, session_id: SESSION_ID, session_created_at: session().created_at,
    message_id: message.id, message_created_at: message.created_at,
  } }]);
  expect(input().value).toBe('Explain this');
  expect(document.activeElement).toBe(input());
  expect(count()).toBe(3);
  expect(send().disabled).toBe(true);
  expect(issue()).toContain('Images are unsupported.');
  expect(JSON.stringify(localStorage)).not.toMatch(/Explain this|literal file data|private\.ts|iVBOR/);
  await enter();
  expect(sent).toHaveLength(0);
  await pick('vision');
  expect(send().disabled).toBe(false);
  expect(sent).toHaveLength(0);
  await enter();
  expect(exact).toBe(true);
  expect(sent).toHaveLength(1);
  expect(JSON.stringify(localStorage)).not.toMatch(/literal file data|private\.ts|iVBOR/);
});

it('ignores stale menu actions and never replaces an existing draft or pending context', async () => {
  const message = savedRequest();
  const original = bridge.invoke;
  let reads = 0;
  bridge.invoke = async (name, args) => {
    if (name === 'read_user_draft') {
      reads += 1;
      return message;
    }
    return original(name, args);
  };
  await mount();
  const stale = draftAction()!;
  expect(stale.enabled).toBe(true);
  await type('Keep this');
  expect(draftAction()?.enabled).toBe(false);
  await type('');
  await act(async () => { await stale.onSelect(); });
  expect(input().value).toBe('');
  expect(reads).toBe(0);
  await textTransfer('drop', 'Keep this file');
  expect(draftAction()?.enabled).toBe(false);
  expect(count()).toBe(1);
  expect(sent).toHaveLength(0);
});

it.each(['edit', 'cancel', 'navigate', 'change', 'error', 'blur'] as const)(
  'drops a delayed request after %s without exposing raw errors or stale context', async (action) => {
    const message = savedRequest();
    const original = bridge.invoke;
    let finish!: () => void;
    bridge.invoke = async (name, args) => {
      if (name === 'read_user_draft') return new Promise((resolve, reject) => {
        finish = () => {
          if (action === 'error') reject('private fixture error');
          else resolve(action === 'change' ? { ...message, created_at: message.created_at + 1 } : message);
        };
      });
      return original(name, args);
    };
    await mount();
    const item = draftAction()!;
    let pending!: void | Promise<void>;
    act(() => { pending = item.onSelect(); });
    expect(finish).toBeDefined();
    if (action === 'edit') {
      await type('Edited');
      await type('');
    } else if (action === 'cancel') {
      const event = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
      await act(async () => { window.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    } else if (action === 'blur') {
      await act(async () => { window.dispatchEvent(new Event('blur')); });
    } else if (action === 'navigate') {
      await click('.sidebar-brand');
      expect(input()).toBeNull();
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', ctrlKey: true, bubbles: true, cancelable: true }));
      });
    }
    await act(async () => { finish(); await pending; });
    expect(input().value).toBe('');
    expect(count()).toBe(0);
    expect(sent).toHaveLength(0);
    expect(container.textContent).not.toContain('private fixture error');
    expect(JSON.stringify(localStorage)).not.toMatch(/Explain this|literal file data|private\.ts|iVBOR/);
    expect(draftAction()?.enabled).toBe(true);
  },
);

it('never offers a draft from a command or an assistant reply', async () => {
  const message = savedRequest('/btw something');
  displayed = { ...displayed, messages: [message, {
    ...userMessage('answer', 'Ordinary answer'), role: 'assistant',
  }] };
  await mount();
  expect(draftAction()).toBeUndefined();
  expect(draftAction('.turn-response')).toBeUndefined();
  expect(sent).toHaveLength(0);
});

it('does not start a read while a turn or queue owns this composer', async () => {
  savedRequest();
  displayed = { ...displayed, busy: true, running_session_id: SESSION_ID, running_session_ids: [SESSION_ID] };
  await mount();
  expect(draftAction()?.enabled).toBe(false);
  await type('Already queued');
  await enter();
  expect(draftAction()?.enabled).toBe(false);
  expect(sent).toHaveLength(0);
});

it('preserves a parked queue and limits its guard to the active chat', async () => {
  const message = savedRequest();
  const queue = enqueuePrompt({}, SESSION_ID, 'Resume when ready').store;
  saveQueueStore(enqueuePrompt(queue, 'unrelated', 'Separate chat').store);
  const original = bridge.invoke;
  let reads = 0;
  bridge.invoke = async (name, args) => {
    if (name === 'read_user_draft') {
      reads += 1;
      return message;
    }
    return original(name, args);
  };
  await mount();
  const action = draftAction()!;
  expect(action.enabled).toBe(false);
  await act(async () => { await action.onSelect(); });
  expect(reads).toBe(0);
  expect(input().value).toBe('');
  expect(count()).toBe(0);
  expect(sent).toHaveLength(0);
  expect(queueForSession(loadQueueStore(), SESSION_ID).map((row) => row.text)).toEqual(['Resume when ready']);
  expect(queueForSession(loadQueueStore(), 'unrelated').map((row) => row.text)).toEqual(['Separate chat']);
});

it('keeps a separate chat queue intact when reusing the active request', async () => {
  const message = savedRequest();
  saveQueueStore(enqueuePrompt({}, 'unrelated', 'Separate chat').store);
  const original = bridge.invoke;
  bridge.invoke = async (name, args) => name === 'read_user_draft' ? message : original(name, args);
  await mount();
  const action = draftAction()!;
  expect(action.enabled).toBe(true);
  await act(async () => { await action.onSelect(); });
  expect(input().value).toBe('Explain this');
  expect(queueForSession(loadQueueStore(), 'unrelated').map((row) => row.text)).toEqual(['Separate chat']);
  expect(sent).toHaveLength(0);
});

const firstRow = session({ model_id: 'plain' });
const newChat = (): WorkspaceSnapshot => ({ ...displayed, session: null, sessions: [], messages: [] });
const createdEvent = (created_at = firstRow.created_at): AgentEvent => ({
  type: 'session_created', workspace_path: displayed.workspace_path, session_id: firstRow.id,
  title: firstRow.title, parent_id: null, mode: firstRow.mode, model_id: firstRow.model_id, created_at,
});

it.each(['late', 'bootstrap', 'replacement', 'legacy'] as const)(
  'matches follow-up attachments to the first-send generation on %s', async (delivery) => {
    displayed = newChat();
    const original = bridge.invoke;
    bridge.invoke = async (name, args) => {
      const result = await original(name, args);
      if (name !== 'send_prompt') return result;
      return {
        session_id: firstRow.id, created_workspace: displayed.workspace_path,
        ...(delivery === 'legacy' ? {} : { created_session_at: firstRow.created_at }),
      };
    };
    await mount();
    await type('Start');
    await enter();
    expect(sent).toHaveLength(1);
    await type('Follow up');
    const followUp = input();
    expect(await textTransfer('drop', 'Staged follow-up only')).toBe(true);
    expect(count()).toBe(1);
    if (delivery === 'bootstrap') {
      displayed = { ...displayed, session: firstRow, sessions: [firstRow], messages: [userMessage('first', 'Start')] };
      await act(async () => {
        bridge.event!({ payload: { type: 'turn_finished', session_id: firstRow.id, reason: 'completed', steps: 1 } });
      });
      expect(send().disabled).toBe(false);
    } else {
      await act(async () => {
        bridge.event!({ payload: createdEvent(firstRow.created_at + (delivery === 'replacement' ? 1 : 0)) });
      });
    }
    expect(count()).toBe(delivery === 'replacement' || delivery === 'legacy' ? 0 : 1);
    expect(followUp.isConnected).toBe(delivery !== 'replacement' && delivery !== 'legacy');
    const saved = loadDraftState();
    expect(saved.drafts[draftStorageKey(firstRow.id)]).toBe('Follow up');
    if (delivery === 'legacy') {
      expect(saved.owners.has(firstRow.id)).toBe(false);
    } else {
      expect(saved.owners.get(firstRow.id)).toEqual({
        kind: 'chat', sessionId: firstRow.id, workspace: displayed.workspace_path, createdAt: firstRow.created_at,
      });
    }
    if (delivery === 'replacement') {
      expect(input().value).toBe('');
      expect(input().readOnly || input().disabled).toBe(true);
      expect(container.textContent).not.toContain('Follow up');
      await act(async () => container.querySelector<HTMLElement>('.steer-recovery summary')!.click());
      expect(container.querySelector('[aria-label="Saved draft"]')?.textContent).toBe('Follow up');
      expect(input().value).toBe('');
    } else {
      expect(input().value).toBe('Follow up');
    }
    expect(JSON.stringify(localStorage)).not.toContain('Staged follow-up only');
    expect(sent).toHaveLength(1);
  },
);

it('discards an early creation after a rejected first send and retries with the new receipt', async () => {
  displayed = newChat();
  const original = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name === 'send_prompt' && rejected) bridge.event!({ payload: createdEvent(firstRow.created_at - 1) });
    const result = await original(name, args);
    return name === 'send_prompt' ? {
      session_id: firstRow.id, created_workspace: displayed.workspace_path, created_session_at: firstRow.created_at,
    } : result;
  };
  await mount();
  await type('Try again');
  await textTransfer('drop', 'Private fixture only');
  rejected = true;
  await enter();
  expect(input().value).toBe('Try again');
  expect(count()).toBe(1);
  rejected = false;
  await enter();
  expect(sent).toHaveLength(2);
  expect(count()).toBe(0);
  await textTransfer('drop', 'Retry follow-up');
  await act(async () => { bridge.event!({ payload: createdEvent() }); });
  expect(count()).toBe(1);
  expect(JSON.stringify(localStorage)).not.toMatch(/Retry follow-up|Private fixture only/);
});

it.each(['Enter', 'Tab', 'click'])('undoes and redoes a local skill before a linked upload via %s without native commands', async action => {
  const original = bridge.invoke;
  bridge.invoke = async (name, args) => {
    if (name === 'get_composer_menu') return { files: [], commands, mcp_prompts: [], skills: [{
      id: 'release', name: 'Release', scope: 'project', path: 'SKILL.md', description: null,
    }] };
    return original(name, args);
  };
  await mount();
  await attach('paste');
  await type('Use @rel for now');
  await selectRange('Use @rel for '.length);
  await click('[aria-label="Mention @fixture.pdf"]');
  expect(input().value).toBe('Use @rel for @fixture.pdf now');
  // Start a fresh, explicit edit before the linked attachment.
  await type('Use @re for @fixture.pdf now');
  await selectRange('Use @re'.length);
  await click('.composer-input');
  const selection = () => [input().selectionStart, input().selectionEnd];
  const before = input().value;
  const after = 'Use @release  for @fixture.pdf now';
  const row = '[data-skill-id="release"]';
  // "re" also matches fixture.pdf. Move past the attachment result.
  expect(mentionRows()[0]?.getAttribute('aria-selected')).toBe('true');
  await press('ArrowDown');
  expect(container.querySelector(row)?.getAttribute('aria-selected')).toBe('true');
  await press('Enter', true);
  expect(input().value).toBe(before);
  if (action === 'click') await click(row);
  else await press(action);
  expect(input().value).toBe(after);
  expect(selection()).toEqual([13, 13]);
  expect(document.activeElement).toBe(input());
  expect(await mediaKey('z')).toBe(true);
  expect(input().value).toBe(before);
  expect(selection()).toEqual([7, 7]);
  expect(await mediaKey('z', { shiftKey: true })).toBe(true);
  expect(input().value).toBe(after);
  expect(selection()).toEqual([13, 13]);
  expect(count()).toBe(1);
  await click('[aria-label="Remove fixture.pdf"]');
  expect(input().value).toBe('Use @release  for now');
  expect(sent).toEqual([]);
});
