// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AgentEvent, ComposerCommand, WorkspaceSnapshot } from '../contract';
import { model, session, snapshot, userMessage, SESSION_ID } from './fixtures';
import { loadDrafts, draftStorageKey } from '../lib/drafts';

// Record only shape, never a media body, file path or raw invoke payload.
const bridge = vi.hoisted(() => ({
  invoke: async (_name: string, _args?: unknown): Promise<unknown> => undefined,
  event: null as null | ((event: { payload: AgentEvent }) => void),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: (name: string, args?: unknown) => bridge.invoke(name, args) }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: async () => '1.0.0' }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: async () => ['/fixture/document.pdf'] }));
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
