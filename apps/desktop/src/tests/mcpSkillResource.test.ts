// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { PermissionModal } from '../components/PermissionModal';
import type { PermissionRequest } from '../contract';
import { mcpSkillReview, permissionAutoApproved, requiresOneTimeConsent } from '../lib/accessMode';
import { createAutoAcceptController } from '../lib/permissionAutoAccept';

const target = 'mcp-skill://resource/from/docs,tasks/to/design/asset://guide/icon.svg';
const request: PermissionRequest = {
  id: '11111111-1111-4111-8111-111111111111', session_id: '22222222-2222-4222-8222-222222222222',
  action: 'read', target, description:
    'Read an MCP resource once while this chat contains remote instructions. Check the skill sources and the destination server before sharing the URI.',
};

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

it('asks separately before reading a resource influenced by remote instructions in every mode', async () => {
  const reply = vi.fn(async () => true);
  const sender = createAutoAcceptController({ reply, toast: vi.fn() });
  for (const path of [target, target.replaceAll('/', '\\'), target.replace('/', '\\')]) {
    const covered = { ...request, target: path };
    expect(mcpSkillReview(covered)).toMatchObject({ label: 'Read resource', missingPreview: false });
    expect(requiresOneTimeConsent(covered)).toBe(true);
    for (const mode of ['ask', 'acceptEdits', 'acceptAll'] as const) {
      expect(permissionAutoApproved(mode, covered)).toBe(false);
    }
    expect(await sender.accept(covered)).toBe(false);
  }
  expect(reply).not.toHaveBeenCalled();
  expect(await sender.accept({ ...request, target: 'notes/ordinary.md' })).toBe(true);
  expect(reply).toHaveBeenCalledExactlyOnceWith(request.id, 'allow');
});

it('shows the exact source, destination and host description and only accepts a deliberate decision', async () => {
  const onDecide = vi.fn(async () => ({ ok: true }));
  const onAcceptAllInChat = vi.fn(async () => ({ ok: true }));
  act(() => root.render(createElement(PermissionModal, {
    request, accessMode: 'acceptAll', onDecide, onAcceptAllInChat,
  })));
  const panel = container.querySelector('[role=alertdialog]')!;
  expect(document.activeElement).toBe(panel);
  expect(panel.querySelector('.permission-value')?.textContent).toBe('Read resource');
  expect(panel.querySelector('.permission-target')?.textContent).toBe(target);
  expect(panel.querySelector('#permission-preview')?.textContent).toBe(request.description);
  expect(panel.querySelector('a,img,iframe,object,svg:not([aria-hidden])')).toBeNull();
  const buttons = Array.from(panel.querySelectorAll('button'));
  expect(buttons.map((button) => button.dataset.decision)).toEqual(['allow', 'deny']);
  for (const key of ['a', 'C', 'Y', 'Enter']) {
    act(() => { panel.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })); });
  }
  expect(onDecide).not.toHaveBeenCalled();
  expect(onAcceptAllInChat).not.toHaveBeenCalled();
  await act(async () => { buttons[0].click(); buttons[0].click(); });
  expect(onDecide).toHaveBeenCalledExactlyOnceWith('allow');
});

it('keeps missing, malformed and unknown resource reviews deny-only', () => {
  for (const path of ['mcp-skill://resource/', 'mcp-skill://resource//', target + '\u202e', 'mcp-skill://resourceX/docs']) {
    expect(mcpSkillReview({ ...request, target: path })?.missingPreview).toBe(true);
  }
  expect(mcpSkillReview({ ...request, description: '   ' })?.missingPreview).toBe(true);
});
