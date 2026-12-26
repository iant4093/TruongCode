// @vitest-environment jsdom
import { act, createElement, createRef, Fragment } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ImageGallery } from '../components/ImageLightbox';
import { MarkdownImages } from '../components/MarkdownImage';
import { ReplyImages } from '../components/ReplyImages';
import { renderMarkdown } from '../lib/markdown';
import { replyImageIndex, replyImagePlan } from '../lib/replyImage';
import { ToolResultImageGrid } from '../components/ToolResultImages';
import { liveReplyPicture, type ImageDocument, type imageSession } from '../lib/markdownImage';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), revoke: vi.fn(),
  views: [] as { view: ReturnType<typeof imageSession>; refresh: () => void }[],
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
// jsdom cannot make trusted clicks. Drive the same explicit read boundary
// as the button, leaving the gesture guard on the real controls intact.
vi.mock('../lib/markdownImage', async load => {
  const actual = await load<typeof import('../lib/markdownImage')>();
  return { ...actual, imageSession(owner: ImageDocument, refresh: () => void) {
    const view = actual.imageSession(owner, refresh);
    host.views.push({ view, refresh });
    return view;
  } };
});

const data = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGOYysDwHwADWAGV+ErUsAAAAABJRU5ErkJggg==';
const tools = [{ media_type: 'image/png', name: 'tool.png', data }];
const plan = ['a.png', 'never.png', 'b.png'].map(path => ({ path, mime: 'image/png', alt: path }));
const reply = { workspace: '/project', path: null, current: () => true, open: vi.fn() };
const region = createRef<HTMLDivElement>();
let root: Root;

function render(owner: ImageDocument = reply, pictures = plan) {
  const children = createElement(Fragment, null,
    createElement(ToolResultImageGrid, { images: tools }),
    createElement('div', { ref: region }, pictures.map((_, i) =>
      createElement('span', { key: i, 'data-md-picture': i }))),
    createElement(MarkdownImages, { region, owner, pictures }),
    createElement(ToolResultImageGrid, { images: tools }),
  );
  act(() => root.render(createElement(ImageGallery, { owner, children })));
}

function button(selector: string) {
  const node = document.querySelector<HTMLButtonElement>(selector);
  if (!node) throw new Error('Missing ' + selector);
  return node;
}

const count = () => document.querySelector('.image-lightbox-count')?.textContent;
const first = () => act(() => button('.tool-result-images button').click());
const close = () => act(() => button('.image-lightbox-close').click());
const next = () => act(() => button('[data-gallery-next]').click());
const tile = (index: number) => '[data-md-picture="' + index + '"] .md-picture-gallery';

async function read(index: number) {
  const { view, refresh } = host.views.at(-1)!;
  await act(async () => { await view.load(index, plan[index]); refresh(); });
  const picture = view.get(index);
  if (typeof picture !== 'object') throw new Error('Expected picture');
  const img = region.current!.querySelector<HTMLImageElement>('[data-md-picture="' + index + '"] img')!;
  Object.defineProperties(img, {
    complete: { value: true }, naturalWidth: { value: 1 }, naturalHeight: { value: 1 },
    currentSrc: { value: picture.url },
  });
  return { picture, decode: () => act(() => { img.dispatchEvent(new Event('load')); }) };
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  let serial = 0;
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = () => 'blob:private-' + ++serial;
    static revokeObjectURL = host.revoke;
  });
  host.views.length = 0;
  host.revoke.mockClear();
  host.invoke.mockReset().mockImplementation(async (name, { path }) => {
    if (name !== 'read_workspace_media') throw new Error('unexpected IPC');
    return { path, name: path, mime: 'image/png', base64: data, bytes: atob(data).length, mtime_ms: 1 };
  });
  root = createRoot(document.body.appendChild(document.createElement('div')));
});
afterEach(() => {
  act(() => root.unmount());
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  expect(reply.open).not.toHaveBeenCalled();
});

it('rechecks a code mention before reading and before revealing stale media, then revokes on removal', async () => {
  const section = document.body.appendChild(document.createElement('div'));
  const index = replyImageIndex();
  const mentions = replyImagePlan(reply);
  section.innerHTML = renderMarkdown('`a.png`', { workspace: '/project', replyImageMention: mentions.add });
  const remove = index.bind(0, reply, section, mentions.entries, []);
  act(() => root.render(createElement(ReplyImages, { index })));
  const { view, refresh } = host.views.at(-1)!;
  const source = section.querySelector('code')!;
  const anchor = button('.reply-images .md-picture-action');
  source.dataset.mdImageMention = '1';
  await view.load(0, mentions.entries[0], anchor);
  expect(host.invoke).not.toHaveBeenCalled();
  source.dataset.mdImageMention = '0';
  const pending = view.load(0, mentions.entries[0], anchor);
  source.textContent = 'b.png';
  await pending;
  expect(view.get(0)).toBe('error');
  expect(host.invoke).toHaveBeenCalledExactlyOnceWith('read_workspace_media', {
    path: 'a.png', expectedWorkspace: '/project',
  });
  expect(section.querySelector('img')).toBeNull();
  source.textContent = 'a.png';
  await act(async () => {
    await view.load(0, mentions.entries[0], anchor);
    refresh();
  });
  const loaded = view.get(0);
  if (typeof loaded !== 'object') throw new Error('Missing preview');
  expect(liveReplyPicture(loaded, loaded.url)).toBe(true);
  expect(section.querySelector('img')?.src).toBe(loaded.url);
  act(() => remove?.());
  expect(liveReplyPicture(loaded, loaded.url)).toBe(false);
  expect(section.querySelector('.reply-images,img')).toBeNull();
  expect(host.revoke).toHaveBeenCalledExactlyOnceWith(loaded.url);
});

it('joins only decoded pictures to the correct tool gallery in document order with no secondary read', async () => {
  render();
  expect(document.querySelector('.md-picture-gallery')).toBeNull();
  first();
  expect(count()).toBe('1 of 2');
  close();
  expect(host.invoke).not.toHaveBeenCalled();
  const last = await read(2);
  expect(button(tile(2)).disabled).toBe(true);
  first();
  expect(count()).toBe('1 of 2');
  close();
  last.decode();
  const firstPhoto = await read(0);
  firstPhoto.decode();
  expect(button(tile(0)).tabIndex).toBe(0);
  expect(button(tile(0)).getAttribute('aria-label')).toBe('View in gallery · a.png');
  expect(document.querySelector(tile(1))).toBeNull();
  act(() => button(tile(0)).click());
  expect(count()).toBeUndefined();
  first();
  expect(count()).toBe('1 of 4');
  for (const { picture } of [firstPhoto, last]) {
    next();
    expect(document.querySelector('[data-image-preview]')?.getAttribute('src')).toBe(picture.url);
    expect(document.querySelector('[data-image-copy]')).not.toBeNull();
    expect(document.querySelector('[data-image-save]')).toBeNull();
  }
  next();
  expect(count()).toBe('4 of 4');
  close();
  expect(document.activeElement).toBe(button('.tool-result-images button'));
  expect(host.invoke.mock.calls).toEqual(['b.png', 'a.png'].map(path =>
    ['read_workspace_media', { path, expectedWorkspace: '/project' }]));
});

it('retires an open group on changed plans and ownership, even for a reused path or ordinal', async () => {
  render();
  const firstPhoto = await read(0);
  firstPhoto.decode();
  first();
  next();
  expect(count()).toBe('2 of 3');
  render(reply, [...plan].reverse());
  expect(count()).toBeUndefined();
  expect(liveReplyPicture(firstPhoto.picture, firstPhoto.picture.url)).toBe(false);
  expect(host.revoke).toHaveBeenCalledExactlyOnceWith(firstPhoto.picture.url);
  expect(document.querySelector('.md-picture-gallery')).toBeNull();
  render();
  const replacement = await read(0);
  replacement.decode();
  first();
  expect(count()).toBe('1 of 3');
  render({ ...reply });
  expect(count()).toBeUndefined();
  expect(liveReplyPicture(replacement.picture, replacement.picture.url)).toBe(false);
  expect(host.invoke).toHaveBeenCalledTimes(2);
});

it('keeps file-document images separate from reply galleries', async () => {
  render({ ...reply, path: 'readme.md' });
  const local = await read(0);
  local.decode();
  expect(liveReplyPicture(local.picture, local.picture.url)).toBe(false);
  expect(document.querySelector(tile(0))).toBeNull();
  expect(document.querySelector('.md-picture-hide')).not.toBeNull();
  first();
  expect(count()).toBe('1 of 2');
  expect(host.invoke).toHaveBeenCalledOnce();
});
