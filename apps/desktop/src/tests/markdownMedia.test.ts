// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { renderMarkdown } from '../lib/markdown';
import { clipPlan, clipSession, replyClipIndex, replyMediaSlot } from '../lib/replyMedia';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
const owner = { workspace: '/project', path: null, current: () => true, open: vi.fn() };
afterEach(() => {
  document.body.replaceChildren();
  vi.clearAllMocks();
});

function prose(text: string, workspace = owner.workspace) {
  const plan = clipPlan(workspace);
  const root = document.body.appendChild(document.createElement('div'));
  root.className = 'md-body';
  root.innerHTML = renderMarkdown(text, { workspace, replyClip: plan.add });
  return { root, entries: plan.entries };
}

it('accepts complete lines of top-level prose with resolved targets and keeps captions in place', () => {
  const { root, entries } = prose([
    'Start', ' [Label](one.mp4 "title")  ', '[*Two*][ref]', 'End',
    '', '[ref]: clips/音.wav', '', '[ref]', '', '[ref][]',
  ].join('\n'));
  expect(entries.map(entry => entry.path)).toEqual(['one.mp4', 'clips/音.wav', 'clips/音.wav', 'clips/音.wav']);
  const slots = [...root.querySelectorAll('p > button.md-reply-link + span[data-md-clip][data-quote-ignore]')];
  expect(slots.map(node => node.previousElementSibling?.textContent)).toEqual(['Label', 'Two', 'ref', 'ref']);
  expect(slots.every(node => !node.childNodes.length)).toBe(true);
  expect(root.querySelector('a, audio, video, source, [src]')).toBeNull();
  expect(renderMarkdown('[Watch](clip.mp4)', { workspace: '/project' })).not.toContain('data-md-clip');
  expect(renderMarkdown('[Watch](clip.mp4)', {
    workspace: '/project', previewLinks: true, replyClip: () => 0,
  })).not.toContain('data-md-clip');
});

it('skips embedded, multiline, nested, unsafe and hidden references with no media source', () => {
  const cases = [
    'Look [clip](x.mp4)', '[clip](x.mp4).', '[a](x.mp4) [b](y.wav)', '[a\nb](x.mp4)',
    '[a](\nx.mp4\n)', '**[clip](x.mp4)**', '~~[clip](x.mp4)~~', '[~~old~~](x.mp4)',
    '    [clip](x.mp4)', '~~~md\n[clip](x.mp4)\n~~~', '`[clip](x.mp4)`',
    '> [clip](x.mp4)', '- [clip](x.mp4)', '1. [clip](x.mp4)', '# [clip](x.mp4)',
    '| header |\n| --- |\n| [clip](x.mp4) |', '<script>\n[clip](x.mp4)\n</script>',
    '[![](thumb.png)](x.mp4)', '![alt](x.mp4)', '[<span>clip</span>](x.mp4)',
    '[`link.wav`](x.mp4)', '[](x.mp4)', '[   ](x.mp4)', '[clip](x.mp4',
    '[clip][none]', '[clip][ref]\n\n[ref]: https://example.test/x.mp4',
    ...['file:///project/x.mp4', '/project/x.mp4', 'C:/work/x.mp4', '../x.mp4', '.private/x.mp4',
      'x.mp4:1', 'x.mp4?y', 'x.mp4#L3', 'x%2emp4', 'x.png', 'https://example.test/z.wav',
      'blob:clip.mp4', 'data:video/mp4,evil.mp4', 'node_modules/clip.mp4'].map(path => '[clip](' + path + ')'),
  ];
  for (const text of cases) {
    const { root, entries } = prose(text);
    expect(entries, text).toEqual([]);
    expect(root.querySelector('[data-md-clip], audio, video, source, [src]'), text).toBeNull();
  }
  expect(invoke).not.toHaveBeenCalled();
});

it('prefers the first linked control for a shared path, respecting the reply cap and unmounts', () => {
  const index = replyClipIndex();
  const codes = prose(Array.from({ length: 9 }, (_, i) => '`' + i + '.wav`').join(' '));
  const links = prose('[First](./0.wav)\n[Second](0.wav)\n[Extra](10.mp4)');
  index.bind(0, owner, codes.root, codes.entries);
  const unmount = index.bind(1, owner, links.root, links.entries);
  expect(index.snapshot()).toHaveLength(8);
  expect(index.snapshot()[0].source.previousElementSibling?.textContent).toBe('First');
  expect(index.snapshot().filter(entry => entry.linked)).toHaveLength(1);
  unmount?.();
  expect(index.snapshot()[0].source.tagName).toBe('CODE');
  expect(index.snapshot()[0].path).toBe('0.wav');
});

it('checks the visible original destination and caption both at mount and before loading', async () => {
  for (const corrupt of [
    (button: HTMLButtonElement) => { button.dataset.replyLink = 'changed.mp4'; },
    (button: HTMLButtonElement) => { button.hidden = true; },
    (button: HTMLButtonElement) => { button.textContent = ' '; },
    (button: HTMLButtonElement) => { button.textContent = '\u200B'; },
    (button: HTMLButtonElement) => { button.disabled = true; },
    (button: HTMLButtonElement) => { button.remove(); },
  ]) {
    const index = replyClipIndex();
    const { root, entries } = prose('[Play](clip.mp4)');
    index.bind(0, owner, root, entries);
    const item = index.snapshot()[0];
    expect(item?.linked).toBe(true);
    const row = item.source.appendChild(document.createElement('span'));
    const load = row.appendChild(document.createElement('button'));
    const session = clipSession(replyMediaSlot(), item, () => {});
    corrupt(root.querySelector<HTMLButtonElement>('.md-reply-link')!);
    expect(index.bind(1, owner, root, entries)).toBeUndefined();
    await session.load(load, row);
    expect(session.state).toBe('idle');
  }
  expect(invoke).not.toHaveBeenCalled();
});

it('only offers Windows link previews when the original destination is unambiguous', () => {
  const workspace = 'C:/project';
  const ok = prose('[*Listen*](media\\sound.wav "Preview")\n\n[Watch](.\\media\\clip.mp4)', workspace);
  expect(ok.entries.map(row => row.path)).toEqual(['media/sound.wav', 'media/clip.mp4']);
  expect(ok.root.querySelector<HTMLButtonElement>('.md-reply-link')?.dataset.replyLink).toBe('media\\sound.wav');
  const nested = prose('[Play][x]\n\n> [x]: media\\-flag.wav\n\n[Safe](media-flag.wav)', workspace);
  expect(nested.entries.map(row => row.path)).toEqual(['media-flag.wav']);
  expect(nested.root.querySelectorAll('.md-reply-link')).toHaveLength(2);
  expect(nested.root.querySelector('[data-md-clip]')?.previousElementSibling?.textContent).toBe('Safe');
  expect(prose('[Watch][x]\n\n[x]: media\\clip.wav', workspace).entries).toEqual([]);
  expect(prose('[Play \\](media-flag.wav)][x]\n\n[x]: media\\-flag.wav', workspace).entries).toEqual([]);
  for (const target of [
    'media\\\\clip.wav', 'media\\-flag.mp4', 'media\\.secret\\clip.wav',
    'media\\..\\clip.wav', 'media\\.\\clip.wav', 'media\\_sample.wav',
    'media\\dir/clip.wav', 'media\\%2Ehidden\\clip.wav', 'media\\AUX.mp4',
    'C:media\\clip.wav', 'media\\file:stream.wav', '\\\\host\\share\\clip.wav',
  ]) {
    for (const source of ['[Play](' + target + ')', '[Play][clip]\n\n[clip]: ' + target]) {
      const { entries, root } = prose(source, workspace);
      expect(entries, source).toEqual([]);
      expect(root.querySelector('[data-md-clip], audio, video, source, [src]'), source).toBeNull();
    }
  }
  expect(invoke).not.toHaveBeenCalled();
});
