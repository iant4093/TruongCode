// @vitest-environment jsdom
import { act, createElement, type ComponentProps, type MouseEvent as Click } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { FileViewer } from '../components/FileViewer';
import { openPreviewBrowserLink, type WorkspaceFileContent } from '../contract';
import { previewLinkCurrent } from '../lib/browserTerminalLink';

const bridge = vi.hoisted(() => ({
  click: null as ((event: Click<HTMLDivElement>) => void) | null,
  invoke: vi.fn(), external: vi.fn(), open: vi.fn(), close: vi.fn(), current: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', async (actual) => ({
  ...await actual<typeof import('@tauri-apps/api/core')>(), invoke: bridge.invoke,
}));
vi.mock('../lib/tauri', async (actual) => ({
  ...await actual<typeof import('../lib/tauri')>(), openExternalUrl: bridge.external,
}));
vi.mock('../components/MarkdownFilePreview', async (actual) => {
  const { MarkdownFilePreview } = await actual<typeof import('../components/MarkdownFilePreview')>();
  return {
    MarkdownFilePreview(props: ComponentProps<typeof MarkdownFilePreview>) {
      bridge.click = props.onClick;
      return createElement(MarkdownFilePreview, props);
    },
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const url = 'https://docs.example.org/guide/path';
const guide: WorkspaceFileContent = {
  path: 'docs/README.md', name: 'README.md', dir: 'docs', extension: 'md', language: 'Markdown',
  size: 44, mtime_ms: 1, binary: false, truncated: false, content: '[Docs](' + url + ') some text',
};
let container: HTMLDivElement;
let root: Root;
const anchor = () => container.querySelector<HTMLAnchorElement>('[data-markdown-preview] a')!;
const notice = () => container.querySelector<HTMLDivElement>('.file-preview-link-notice');
const approval = () => notice()?.querySelector<HTMLButtonElement>('.button');
function render(file = guide, props: Partial<ComponentProps<typeof FileViewer>> = {}) {
  act(() => root.render(createElement(FileViewer, {
    path: file.path, file, expectedWorkspace: '/workspace', loading: false, error: null, editors: [],
    onClose: bridge.close, revealLabel: 'Reveal', onRetry: vi.fn(), onRefresh: async () => null,
    onOpenFile: vi.fn(), onOpenInEditor: vi.fn(), onReveal: vi.fn(),
    currentFile: bridge.current, onOpenPreviewLink: bridge.open, ...props,
  })));
}
beforeEach(() => {
  vi.clearAllMocks();
  bridge.current.mockReturnValue(true);
  bridge.external.mockRejectedValue(new Error('denied private-content'));
  bridge.invoke.mockResolvedValue({ exists: true, size: guide.size, mtime_ms: guide.mtime_ms });
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.spyOn(HTMLElement.prototype, 'getClientRects').mockReturnValue([new DOMRect(8, 9, 40, 20)] as unknown as DOMRectList);
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 350, 170));
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});
afterEach(() => {
  act(() => root.unmount());
  document.getSelection()?.removeAllRanges();
  container.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

// Exercise the viewer's handler independently of DOM dispatch. Real synthetic
// dispatch stays untrusted and cannot activate either the link or the action.
async function activate(detail = 0) {
  await act(async () => bridge.click!({
    isTrusted: true, type: 'click', target: anchor(), currentTarget: anchor().closest('.file-preview-scroll'),
    button: 0, detail, preventDefault: vi.fn(), stopPropagation: vi.fn(),
  } as unknown as Click<HTMLDivElement>));
}

it('tries the existing opener first, shows only the host and restores focus on Escape', async () => {
  render();
  act(() => anchor().click());
  expect(bridge.external).not.toHaveBeenCalled();
  await activate();
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith(url);
  expect(approval()?.getAttribute('aria-label')).toBe('Open docs.example.org in a new Browser tab');
  expect(document.activeElement).toBe(approval());
  expect(notice()?.textContent).not.toMatch(/private-content|guide|path/);
  act(() => approval()!.click());
  expect(bridge.open).not.toHaveBeenCalled();
  act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })); });
  expect(bridge.close).not.toHaveBeenCalled();
  expect(notice()).toBeNull();
  expect(document.activeElement).toBe(anchor());
});

it('does nothing on successful external open or repeated pointer activation', async () => {
  render();
  bridge.external.mockResolvedValueOnce(undefined);
  await activate(1);
  await activate(2);
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith(url);
  expect(notice()).toBeNull();
  expect(bridge.open).not.toHaveBeenCalled();
});

it.each([
  ['truncated file', url, true],
  ['private query', url + '?state=private-content', false],
  ['credentials', 'https://user:pass@docs.example.org/x', false],
  ['local host', 'https://localhost/x', false],
  ['fragment', url + '#fragment', false],
  ['mail address', 'mailto:user@example.org', false],
] as const)('never offers Browser for a %s', async (_, href, truncated) => {
  render({ ...guide, content: '[Docs](' + href + ')', truncated });
  await activate();
  expect(bridge.external).toHaveBeenCalledExactlyOnceWith(href);
  expect(notice()?.textContent).toBe('Could not open this link.');
  expect(approval()).toBeNull();
  expect(bridge.open).not.toHaveBeenCalled();
});

it.each(['content', 'reload', 'project', 'path', 'owner', 'href', 'label', 'identity', 'focus', 'obscured', 'blur'] as const)(
  'drops a late shell result when %s changes', async (change) => {
    render();
    let deny!: () => void;
    bridge.external.mockImplementationOnce(() => new Promise((_, reject) => { deny = () => reject(new Error('private')); }));
    await activate();
    const original = anchor();
    switch (change) {
      case 'content': render({ ...guide, content: guide.content + ' extra' }); break;
      case 'reload': render({ ...guide }); break;
      case 'project': render(guide, { expectedWorkspace: '/other' }); break;
      case 'path': render({ ...guide, path: 'folder/README.md' }); break;
      case 'owner': bridge.current.mockReturnValue(false); break;
      case 'href': original.href = 'https://docs.example.org/other'; break;
      case 'label': original.textContent = 'Changed'; break;
      case 'identity': original.replaceWith(original.cloneNode(true)); break;
      case 'focus': act(() => container.querySelector('button')!.focus()); break;
      case 'obscured': render(guide, { suspended: true }); break;
      case 'blur': act(() => { window.dispatchEvent(new Event('blur')); }); break;
    }
    await act(async () => deny());
    expect(notice()).toBeNull();
    expect(bridge.close).not.toHaveBeenCalled();
    expect(bridge.open).not.toHaveBeenCalled();
  });

it('does not disturb a later selection or keep the notice after expiry', async () => {
  vi.useFakeTimers();
  render();
  await activate();
  expect(approval()).toBeTruthy();
  const selection = document.getSelection()!;
  act(() => {
    selection.selectAllChildren(anchor());
    document.dispatchEvent(new Event('selectionchange'));
  });
  expect(notice()).toBeNull();
  expect(selection.toString()).toBe('Docs');
  selection.removeAllRanges();
  await activate(1);
  expect(document.activeElement).toBe(anchor());
  expect(approval()).toBeTruthy();
  act(() => vi.advanceTimersByTime(10_001));
  expect(notice()).toBeNull();
  expect(bridge.open).not.toHaveBeenCalled();
});

it('rejects an off-screen or inert anchor and preserves ordinary selection', () => {
  render();
  const element = anchor();
  const current = previewLinkCurrent(element.closest('[data-markdown-preview]')!, element);
  expect(current()).toBe(true);
  element.setAttribute('inert', '');
  expect(current()).toBe(false);
  element.removeAttribute('inert');
  vi.mocked(HTMLElement.prototype.getClientRects).mockReturnValue([new DOMRect(360, 0, 80, 20)] as unknown as DOMRectList);
  expect(current()).toBe(false);
});

it('binds the approval IPC to the exact project and chat without passing a local path or retrying', async () => {
  const chat = { sessionId: '10500000-0000-4000-8000-000000000004', createdAt: 37, parentId: null };
  bridge.invoke.mockRejectedValueOnce(new Error('stale'));
  await expect(openPreviewBrowserLink(url, '/workspace', chat)).rejects.toThrow('stale');
  expect(bridge.invoke).toHaveBeenCalledExactlyOnceWith('browser_open_preview_link', { url, workspace: '/workspace', chat });
});
