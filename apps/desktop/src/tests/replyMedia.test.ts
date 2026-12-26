// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { TurnCard } from '../components/TurnCard';
import type { WorkspaceMedia } from '../contract';
import type { FileNavigation } from '../lib/fileNavigation';
import { buildTurnsFromMessages, type TurnStatus } from '../lib/ledger';
import { imageBudget } from '../lib/markdownImage';
import { MAX_RECORDING_BYTES } from '../lib/recordings';
import { observeTrayVisibility, watchVisibility } from '../lib/visibility';
import {
  clipBlob, clipMention, clipPlan, clipSession, replyClipIndex, replyMediaSlot, type ReplyClip,
} from '../lib/replyMedia';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, reasoningPart, SESSION_ID, textPart, userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const source = [
  'Listen to `clips/音.wav` or `./clips/音.wav`. Watch `demo.mp4`.',
  '', 'Ordinary.mp3 [`link.webm`](target.md) ~~`old.mov`~~ `https://example.test/silent.wav`',
  '', '~~~txt', '`inside.wav`', '~~~', '', '<code>hidden.mp4</code>',
  '', '![caption](bad.wav) `../other.mp4` `./.hidden/test.mp3` `secret.key.mp4`',
].join('\n');
const [turn] = buildTurnsFromMessages([
  userMessage(MESSAGE_ID, '`prompt.wav`'),
  assistantMessage(MESSAGE_ID_2, [reasoningPart('`reasoning.mp4`'), textPart(source)]),
]);
const current = vi.fn(() => true);
const navigation: FileNavigation = {
  sessionId: SESSION_ID, workspace: '/project', open: vi.fn(),
  pictures: { budget: imageBudget(), clips: replyMediaSlot(), current },
};
const data = btoa('RIFF0000WAVE');
const audio: WorkspaceMedia = {
  path: 'clips/音.wav', name: '音.wav', mime: 'audio/wav', bytes: 12, mtime_ms: 1, base64: data,
};
const create = vi.fn();
const revoke = vi.fn();
const copy = vi.fn();
let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('navigator', { platform: 'Win32', clipboard: { writeText: copy } });
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = create;
    static revokeObjectURL = revoke;
  });
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  current.mockReturnValue(true);
  invoke.mockReset().mockResolvedValue(audio);
  create.mockReset().mockReturnValue('blob:verified');
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

const noop = () => {};
function render(status: TurnStatus, options?: FileNavigation, reply = turn) {
  act(() => root.render(createElement(TurnCard, {
    turn: { ...reply, status }, selectedCallId: null, onSelectTool: noop, onForkHere: noop,
    onRewindHere: noop, onQuote: noop, sessionLinks: new Map(), onOpenSessionLink: noop,
    navigation: options,
  })));
}

it('only accepts visible relative recordings with supported extensions and unambiguous spelling', () => {
  for (const workspace of ['/project', 'C:/workspace']) {
    for (const path of [
      'clip.wav', 'dir/音.OGG', 'f.mp3', 'test.flac', 'test.M4A', 'a/video-2.mp4', 'x.MOV', '艺术/1.webm',
    ]) expect(clipMention(workspace, './' + path)?.path).toBe(path);
    for (const path of [
      'clip.wav ', ' cat/c.wav', 'cat f.mp4', 'blob:test.mp4', 'data:audio/mp3,x.mp3', 'https://x/clip.mov',
      '/project/test.wav', 'C:/workspace/clip.mp4', '\\src\\clip.wav', 'foo//bar.wav', '../x.mp4', 'a/../f.mp4',
      'a/.hidden/f.mp4', '.env/foo.wav', 'node_modules/x.mp4', 'a/aux.mov', 'a/secret.ogg', 'b/CON.mp4',
      'f.mp4:1', 'clip.mp4#x', 't.mp4?x', 'a%2fb.wav', 'test.wav\n', 'a\u202ed.mp4', 'a\u200bd.mp4',
      'a.m3u8', 'a.mp4.svg', 'x.pdf', 'x.webp', '.wav', 'x'.repeat(512) + '.wav',
    ]) expect(clipMention(workspace, path), path).toBeUndefined();
  }
  expect(clipMention('', 'foo.wav')).toBeUndefined();
});

it('retains source and copy, excludes non-prose, deduplicates and never trusts scripted gestures', async () => {
  render('completed', navigation);
  const buttons = [...host.querySelectorAll<HTMLButtonElement>('[data-clip-load]')];
  expect(buttons.map(node => node.getAttribute('aria-label'))).toEqual([
    'Load audio · clips/音.wav', 'Load video · demo.mp4',
  ]);
  expect(host.querySelector('.turn-bubble [data-reply-clip], a button, .md-body button button')).toBeNull();
  expect(host.querySelector('audio,video')).toBeNull();
  expect(host.querySelector('.turn-feed')?.textContent).not.toContain('Load audio');
  expect(host.querySelector('[data-md-clip]')?.textContent).toBe('clips/音.wav');
  buttons.forEach(button => button.click());
  host.querySelector<HTMLButtonElement>('.reply-clip-path')!.click();
  expect(navigation.open).not.toHaveBeenCalled();
  expect(current).not.toHaveBeenCalled();
  expect(create).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalled();
  await act(async () => host.querySelector<HTMLButtonElement>('.turn-copy-button')!.click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(source);
});

it('offers independent local controls beside complete linked captions and preserves original copy', async () => {
  const markdown = [
    'Before', '[**Watch demo**](./demo.mp4)', 'After', '', '[Listen][audio]',
    '', '[Again](demo.mp4)', '', '[audio]: clips/音.wav',
  ].join('\n');
  const [reply] = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, '[Prompt](prompt.wav)'),
    assistantMessage(MESSAGE_ID_2, [reasoningPart('[Hidden](reasoning.mov)'), textPart(markdown)]),
  ]);
  for (const status of ['streaming', 'error', 'cancelled', 'max_steps'] as const) {
    render(status, navigation, reply);
    expect(host.querySelector('[data-reply-clip]')).toBeNull();
  }
  render('completed', navigation, reply);
  const buttons = [...host.querySelectorAll<HTMLButtonElement>('[data-clip-load]')];
  expect(buttons.map(button => button.getAttribute('aria-label'))).toEqual([
    'Load video · demo.mp4', 'Load audio · clips/音.wav',
  ]);
  const captions = [...host.querySelectorAll('.md-body button.md-reply-link')];
  expect(captions.map(node => node.textContent)).toEqual(['Watch demo', 'Listen', 'Again']);
  expect(captions[0]?.querySelector('strong')?.textContent).toBe('Watch demo');
  expect(captions[0]?.nextElementSibling?.contains(buttons[0])).toBe(true);
  expect(captions[1]?.nextElementSibling?.contains(buttons[1])).toBe(true);
  expect(captions[2]?.nextElementSibling?.querySelector('[data-reply-clip]')).toBeFalsy();
  expect(host.querySelector('.md-body button button, .turn-bubble [data-reply-clip], audio, video')).toBeNull();
  expect(host.querySelector('.reply-clip-path')?.getAttribute('aria-label')).toBe('Open demo.mp4');
  buttons.forEach(button => button.click());
  expect(invoke).not.toHaveBeenCalled();
  expect(navigation.open).not.toHaveBeenCalled();
  await act(async () => host.querySelector<HTMLButtonElement>('.turn-copy-button')!.click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(markdown);
  render('completed', { ...navigation, pictures: undefined }, reply);
  expect(host.querySelector('[data-reply-clip]')).toBeNull();
  expect(buttons.every(button => !button.isConnected)).toBe(true);
});

it('skips incomplete, cancelled and detached responses', () => {
  for (const status of ['streaming', 'error', 'max_steps', 'cancelled'] as const) {
    render(status, navigation);
    expect(host.querySelector('[data-md-clip],[data-reply-clip]')).toBeNull();
  }
  for (const options of [undefined, { ...navigation, pictures: undefined },
    { ...navigation, sessionId: null }, { ...navigation, workspace: '' }]) {
    render('completed', options);
    expect(host.querySelector('[data-md-clip],[data-reply-clip]')).toBeNull();
  }
  expect(invoke).not.toHaveBeenCalled();
});

function clip(path = audio.path) {
  const owner = { workspace: '/project', path: null, current, open: vi.fn() };
  const source = host.appendChild(document.createElement('code'));
  source.textContent = path;
  const row = host.appendChild(document.createElement('div'));
  const button = row.appendChild(document.createElement('button'));
  const item: ReplyClip = { ...clipMention(owner.workspace, path)!, source, owner };
  return { item, button, row };
}

it('orders and bounds visible mentions across blocks, apart from stale or forged markup', () => {
  const index = replyClipIndex();
  const { item } = clip();
  const mount = (order: number, paths: string[]) => {
    const section = host.appendChild(document.createElement('div'));
    const plan = clipPlan('/project');
    for (const path of paths) {
      const marker = plan.add(path);
      if (marker === null) continue;
      const code = section.appendChild(document.createElement('code'));
      code.dataset.mdClip = String(marker);
      code.textContent = path;
    }
    return index.bind(order, item.owner, section, plan.entries);
  };
  const unmount = mount(1, ['clip.wav', 'two.mp4']);
  mount(0, ['old.mov', './clip.wav']);
  expect(index.snapshot().map(entry => entry.path)).toEqual(['old.mov', 'clip.wav', 'two.mp4']);
  unmount?.();
  expect(index.snapshot().map(entry => entry.path)).toEqual(['old.mov', 'clip.wav']);
  mount(2, Array.from({ length: 100 }, (_, i) => i + '.mp3'));
  expect(index.snapshot()).toHaveLength(8);
  expect(host.querySelectorAll('[data-md-clip]')).toHaveLength(28);
});

it('recognizes mixed-case M4V replies only as local, matching MPEG-4 video', () => {
  const item = clipMention('/project', './clips/夏.M4v')!;
  expect(item.path).toBe('clips/夏.M4v');
  expect(item.mime).toBe('video/mp4');
  const reply: WorkspaceMedia = {
    path: item.path, name: '夏.M4v', mime: 'video/mp4', mtime_ms: 1, bytes: 69,
    base64: 'AAAAEGZ0eXBNNFYgAAAAAAAAACxtb292AAAAJHRyYWsAAAAcbWRpYQAAABRoZGxyAAAAAAAAAAB2aWRlAAAACW1kYXR4',
  };
  expect(clipBlob(item, reply)).toMatchObject({ type: 'video/mp4', size: 69 });
  expect(clipBlob(item, { ...reply, mime: 'video/x-m4v' })).toBeUndefined();
  for (const path of ['../outside.m4v', 'https://site/file.M4V', 'demo.m4v.svg', '.secret/a.m4v']) {
    expect(clipMention('/project', path)).toBeUndefined();
  }
  expect(invoke).not.toHaveBeenCalled();
});

it('rejects an unexpected IPC identity, name, payload, MIME or size before allocating a source', () => {
  const { item } = clip();
  expect(clipBlob(item, audio)?.type).toBe('audio/wav');
  for (const change of [
    { path: 'other.wav' }, { name: 'private.wav' }, { mime: 'audio/mpeg' }, { bytes: 0 },
    { bytes: MAX_RECORDING_BYTES + 1 }, { bytes: 4 }, { base64: 'blob:unsafe' },
    { base64: 'not-a-base64@@@@' }, { base64: 'AQJ=', bytes: 2 },
  ]) expect(clipBlob(item, { ...audio, ...change })).toBeUndefined();
  expect(create).not.toHaveBeenCalled();
});

function urlPlayer() {
  const player = document.createElement('audio');
  Object.defineProperty(player, 'srcObject', { get: () => null, set: () => { throw new TypeError('MediaStream only'); } });
  vi.spyOn(player, 'load').mockImplementation(noop);
  return player;
}

it('binds the exact path and workspace, stops the prior player and releases both fallback URLs', async () => {
  const slot = replyMediaSlot();
  const first = clip();
  const second = clip('demo.mp4');
  const a = clipSession(slot, first.item, noop);
  const b = clipSession(slot, second.item, noop);
  create.mockReturnValueOnce('blob:first').mockReturnValueOnce('blob:second');
  await a.load(first.button, first.row);
  const player = urlPlayer();
  const earlier = a.blob!;
  a.bind(player);
  expect(a.url).toBe('blob:first');
  expect(a.state).toBe('ready');
  expect(player.src).toBe('blob:first');
  Object.defineProperty(player, 'paused', { value: false });
  const pause = vi.spyOn(player, 'pause').mockImplementation(noop);
  invoke.mockResolvedValueOnce({ ...audio, path: 'demo.mp4', name: 'demo.mp4', mime: 'video/mp4',
    base64: btoa('0000ftypisom') });
  await b.load(second.button, second.row);
  b.bind(urlPlayer());
  expect(pause).toHaveBeenCalledTimes(1);
  expect(player.load).toHaveBeenCalledTimes(1);
  expect(player.hasAttribute('src')).toBe(false);
  expect(a.url).toBeUndefined();
  expect(a.state).toBe('idle');
  expect(b.url).toBe('blob:second');
  expect(revoke.mock.calls).toEqual([['blob:first']]);
  a.dispose();
  b.fail(earlier);
  expect(b.url).toBe('blob:second');
  current.mockReturnValue(false);
  slot.verify();
  b.dispose();
  expect(b.url).toBeUndefined();
  expect(revoke.mock.calls).toEqual([['blob:first'], ['blob:second']]);
  expect(invoke.mock.calls).toEqual(['clips/音.wav', 'demo.mp4'].map(path =>
    ['read_workspace_media', { path, expectedWorkspace: '/project' }]));
});

it('uses a verified local Blob directly when supported and clears it synchronously on retirement', async () => {
  const { item, button, row } = clip();
  const slot = replyMediaSlot();
  const session = clipSession(slot, item, noop);
  const player = document.createElement('audio');
  Object.defineProperty(player, 'srcObject', { value: null, writable: true });
  vi.spyOn(player, 'load').mockImplementation(noop);
  await session.load(button, row);
  const blob = session.blob!;
  expect(blob.type).toBe('audio/wav');
  session.bind(player);
  expect(player.srcObject).toBe(blob);
  expect(session.bound(player)).toBe(true);
  expect(player.hasAttribute('src')).toBe(false);
  expect(create).not.toHaveBeenCalled();
  current.mockReturnValue(false);
  slot.verify();
  expect(player.srcObject).toBeNull();
  expect(player.load).toHaveBeenCalledTimes(1);
  expect(session.blob).toBeUndefined();
  expect(session.state).toBe('idle');
  expect(revoke).not.toHaveBeenCalled();
});

it('refuses another player or a replacement source even with the same display name', async () => {
  const { item, button, row } = clip();
  const slot = replyMediaSlot();
  const session = clipSession(slot, item, noop);
  const player = urlPlayer();
  await session.load(button, row);
  session.bind(player);
  expect(session.bound(player)).toBe(true);
  const other = urlPlayer();
  other.src = player.src;
  expect(session.bound(other)).toBe(false);
  player.src = 'blob:unverified';
  expect(session.bound(player)).toBe(false);
  slot.verify();
  expect(session.blob).toBeUndefined();
  expect(player.hasAttribute('src')).toBe(false);
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:verified');
});

it('drops a stale reply or pending read and rejects unbound and hidden code before IPC', async () => {
  const slot = replyMediaSlot();
  const { item, button, row } = clip();
  const session = clipSession(slot, item, noop);
  item.source.textContent = 'replace.wav';
  await session.load(button, row);
  item.source.textContent = item.text;
  item.source.hidden = true;
  await session.load(button, row);
  item.source.hidden = false;
  await session.load(button, document.createElement('div'));
  current.mockReturnValue(false);
  await session.load(button, row);
  expect(invoke).not.toHaveBeenCalled();
  current.mockReturnValue(true);
  let complete!: (value: WorkspaceMedia) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
  const pending = session.load(button, row);
  expect(session.state).toBe('loading');
  await session.load(button, row);
  const other = clip();
  const next = clipSession(slot, other.item, noop);
  await next.load(other.button, other.row);
  expect(next.state).toBe('error');
  expect(invoke).toHaveBeenCalledTimes(1);
  item.source.remove();
  slot.verify();
  expect(session.state).toBe('idle');
  complete(audio);
  await pending;
  expect(create).not.toHaveBeenCalled();
  await next.load(other.button, other.row);
  expect(next.state).toBe('ready');
  next.bind(urlPlayer());
  next.close();
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:verified');
});

it('retires reply media on native tray hide and rejects stale reads without a document blur', async () => {
  const slot = replyMediaSlot();
  const { item, button, row } = clip();
  const session = clipSession(slot, item, noop);
  const events = new Map<boolean, () => void>();
  let visible = true;
  const dispose = observeTrayVisibility(async (hidden, callback) => {
    events.set(hidden, callback);
    return () => { events.delete(hidden); };
  }, async () => visible);
  const unwatch = watchVisibility(session.verify);
  const tray = async (hidden: boolean) => {
    visible = !hidden;
    events.get(hidden)!();
    await Promise.resolve();
  };
  try {
    await session.load(button, row);
    const node = urlPlayer();
    session.bind(node);
    expect(session.bound(node)).toBe(true);
    await tray(true);
    expect(document.hidden).toBe(false);
    expect(session.state).toBe('idle');
    expect(session.bound(node)).toBe(false);
    expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:verified');
    await session.load(button, row);
    expect(invoke).toHaveBeenCalledTimes(1);
    await tray(false);
    expect(session.state).toBe('idle');
    let complete!: (value: WorkspaceMedia) => void;
    invoke.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
    const pending = session.load(button, row);
    expect(session.state).toBe('loading');
    await tray(true);
    await tray(false);
    complete(audio);
    await pending;
    expect(session.state).toBe('idle');
    expect(session.blob).toBeUndefined();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(create).toHaveBeenCalledTimes(1);
  } finally {
    unwatch();
    dispose();
    session.dispose();
  }
});

it('never discloses denial details or late blobs after a prompt intervenes', async () => {
  const slot = replyMediaSlot();
  const { item, button, row } = clip();
  const session = clipSession(slot, item, noop);
  invoke.mockRejectedValueOnce(new Error('private host error'));
  await session.load(button, row);
  expect(session.state).toBe('error');
  expect(session.url).toBeUndefined();
  const pending = session.load(button, row);
  current.mockReturnValue(false);
  await pending;
  expect(create).not.toHaveBeenCalled();
  current.mockReturnValue(true);
  expect(session.state).toBe('idle');
  await session.load(button, row);
  session.bind(urlPlayer());
  session.fail(session.blob!);
  expect(session.state).toBe('error');
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:verified');
  expect(invoke).toHaveBeenCalledTimes(3);
});

it('keeps literal Windows recording references and resolves only one separator style on Windows roots', () => {
  for (const workspace of ['C:/workspace', 'd:/Audio Samples', '//host/share']) {
    for (const text of ['render\\video.MOV', '.\\render\\video.MOV']) {
      expect(clipMention(workspace, text)).toEqual({ path: 'render/video.MOV', text, mime: 'video/quicktime' });
    }
    expect(clipMention(workspace, '.\\曲.wav')).toMatchObject({ path: '曲.wav', text: '.\\曲.wav' });
    for (const text of [
      'render\\..\\x.mp4', '..\\test.wav', '.\\.\\clip.wav', 'render\\.\\x.wav',
      '.\\render/clip.wav', 'render/sub\\clip.wav', './render\\clip.wav', 'render\\\\x.wav',
      'C:clip.wav', 'C:render\\clip.wav', 'C:\\workspace\\clip.wav', '\\render\\clip.wav',
      '\\\\share\\files\\clip.wav', '\\\\?\\C:\\files\\x.wav', '\\\\.\\AUX\\x.wav',
      'cmd /c play\\clip.wav', '-play\\clip.wav', 'render\\-clip.wav', 'render\\COM¹.wav',
      'render\\NUL.mov', 'render\\aux.wav', 'render\\name.wav:alt.wav', 'render\\x.wav::$DATA.wav',
      '.hidden\\test.wav', 'render\\.secrets\\clip.wav', 'render\\secret.key.wav', 'render\\auth.json\\x.wav',
      'render%5Cx.wav', 'render\\%2e%2e\\clip.wav', 'render\\%2Fclip.wav', 'render.\\clip.wav',
      'render\\clip.wav#L1', 'render\\clip.wav?x.mp4', '@render\\clip.wav', 'render\\x\u202e.wav',
    ]) expect(clipMention(workspace, text), text).toBeUndefined();
  }
  for (const workspace of ['', '/project', 'C:workspace', 'relative', 'C:/bad/../work', '//host', '/C:/work']) {
    expect(clipMention(workspace, 'render\\test.wav')).toBeUndefined();
    expect(clipMention(workspace, '.\\test.wav')).toBeUndefined();
  }
  expect(invoke).not.toHaveBeenCalled();
});

it('deduplicates Windows code and links with literal copy and explicit-only loading', async () => {
  const markdown = [
    'Use `.\\clips\\音.wav` or `clips/音.wav`.',
    '', '[Video](render\\demo.webm)', '', '`render/demo.webm`',
  ].join('\n');
  const [reply] = buildTurnsFromMessages([
    userMessage(MESSAGE_ID, '`render\\prompt.wav`'),
    assistantMessage(MESSAGE_ID_2, [textPart(markdown)]),
  ]);
  render('completed', { ...navigation, workspace: 'D:/Audio' }, reply);
  const loads = [...host.querySelectorAll<HTMLButtonElement>('[data-clip-load]')];
  expect(loads.map(node => node.getAttribute('aria-label')).sort()).toEqual([
    'Load audio · clips/音.wav', 'Load video · render/demo.webm',
  ]);
  expect(host.querySelector('code[data-md-clip]')?.textContent).toBe('.\\clips\\音.wav');
  const video = host.querySelector<HTMLButtonElement>('button[data-reply-link]');
  expect(video?.dataset.replyLink).toBe('render\\demo.webm');
  expect(video?.nextElementSibling?.querySelector('[data-clip-load]')).toBeTruthy();
  expect(host.querySelector('audio,video,[src]')).toBeNull();
  loads.forEach(button => button.click());
  expect(navigation.open).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalled();
  await act(async () => host.querySelector<HTMLButtonElement>('.turn-copy-button')!.click());
  expect(copy).toHaveBeenCalledExactlyOnceWith(markdown);
});
