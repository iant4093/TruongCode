// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { saveChatImage, type ImageAttachmentInput } from '../contract';
import { saveOriginalAction, type ChatImageScope } from '../lib/chatImage';
import { buildTurnsFromMessages, type TurnView } from '../lib/ledger';
import { assistantMessage, imagePart, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, toolCallPart, toolMessage,
  userMessage } from './fixtures';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const data = 'iVBORw0KGgoAAAANSUhEUg==';
const src = 'data:image/png;base64,' + data;
const sha256 = 'ab'.repeat(32);
const digest = vi.fn();
const owner = { expectedWorkspace: '/work/demo', sessionId: SESSION_ID, messageId: MESSAGE_ID, callId: null };
const resultId = 'cccccccc-cccc-4ccc-8ccc-cccccccccccc';
const active = () => true;

function fixture() {
  const callId = 'call•one';
  const name = 'browser_screenshot';
  const turns = buildTurnsFromMessages([
    { ...userMessage(MESSAGE_ID, ''), parts: [imagePart('image/png', data, '../private/file.png')] },
    assistantMessage(MESSAGE_ID_2, [toolCallPart(callId, name, {})]),
    toolMessage(resultId, [{ type: 'tool_result', name, call_id: callId, output: '/private/output.png',
      truncated: false, is_error: false, images: [{ media_type: 'image/png', data, name: 'C:\\tmp\\run.exe' }] }]),
  ]);
  const turn = turns[0];
  const tool = turn.tools[0];
  const image = turn.request!.images![0];
  const current = vi.fn<() => TurnView[] | null>(() => turns);
  const visible = vi.fn(active);
  const scope: ChatImageScope = { ...owner, turns, current };
  const button = document.createElement('button');
  const bind = (item: ImageAttachmentInput = image, url = src) => saveOriginalAction(scope, item, url, button, visible);
  return { turn, tool, current, visible, image, bind };
}

beforeEach(() => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  digest.mockReset().mockResolvedValue(new Uint8Array(32).fill(0xab).buffer);
  vi.stubGlobal('crypto', { subtle: { digest } });
  invoke.mockReset().mockResolvedValue(true);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('Save original image', () => {
  it('proves the selected user or assistant call by exact base64 and sends no pixels, paths or names', async () => {
    const { bind, tool } = fixture();
    const user = bind()!;
    const result = bind(tool.images[0])!;
    expect(digest).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
    expect(await user(active)).toBe('saved');
    expect(await result(active)).toBe('saved');
    expect(digest.mock.calls).toEqual(Array(2).fill(['SHA-256', new TextEncoder().encode(data)]));
    expect(invoke.mock.calls).toEqual([
      ['save_chat_image', { ...owner, sha256 }],
      ['save_chat_image', { ...owner, messageId: MESSAGE_ID_2, callId: tool.callId, sha256 }],
    ]);
  });

  it('rejects optimistic, unpaired, hidden, re-used and ambiguous owners', () => {
    const { bind, image, turn, tool } = fixture();
    expect(bind({ ...image })).toBeNull();
    turn.request!.id = null;
    expect(bind()).toBeNull();
    tool.name = '  ToDoWrite ';
    expect(bind(tool.images[0])).toBeNull();
    tool.name = 'capture';
    tool.resultId = undefined;
    expect(bind(tool.images[0])).toBeNull();
    tool.resultId = resultId;
    tool.messageId = null;
    expect(bind(tool.images[0])).toBeNull();
    tool.messageId = MESSAGE_ID_2;
    turn.tools.push({ ...tool, images: [] });
    expect(bind(tool.images[0])).toBeNull();
  });

  it('never hashes a hidden, unloaded, foreign, mismatched or changed image', async () => {
    const { bind, visible, image } = fixture();
    const save = bind()!;
    expect(await save(() => false)).toBeNull();
    expect(bind(image, 'https://host/pic.png')).toBeNull();
    expect(bind(image, src.replace('png', 'jpeg'))).toBeNull();
    expect(await bind(image, src + 'AAAA')!(active)).toBeNull();
    visible.mockReturnValue(false);
    expect(await save(active)).toBeNull();
    visible.mockReturnValue(true);
    image.data += 'AAAA';
    expect(await save(active)).toBeNull();
    expect(digest).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
  });

  it('hides the action for unsuccessful tools and oversized or invalid result rows', () => {
    const { tool, bind } = fixture();
    const result = tool.images[0];
    tool.status = 'error';
    expect(bind(result)).toBeNull();
    tool.status = 'completed';
    tool.isError = true;
    expect(bind(result)).toBeNull();
    tool.isError = false;
    tool.name = ' ';
    expect(bind(result)).toBeNull();
    tool.name = 'capture';
    tool.images = Array(5).fill(result);
    expect(bind(result)).toBeNull();
    tool.images = [result];
    result.data = 'A'.repeat(Math.ceil(4 * 1024 * 1024 / 3) * 4);
    expect(bind(result)).toBeNull();
    expect(digest).not.toHaveBeenCalled();
  });

  it.each(['blur', 'visibilitychange', 'selection', 'tab', 'owner', 'tool-result'])(
    'stops before opening the dialog after %s changes during hashing', async action => {
      const { bind, turn, tool, current, visible } = fixture();
      const first = bind(tool.images[0])!(active);
      expect(digest).toHaveBeenCalledOnce();
      if (action === 'blur') window.dispatchEvent(new Event('blur'));
      if (action === 'visibilitychange') document.dispatchEvent(new Event('visibilitychange'));
      if (action === 'selection') visible.mockReturnValue(false);
      if (action === 'tab') current.mockReturnValue(null);
      if (action === 'owner') current.mockReturnValue([{ ...turn, tools: [{ ...tool }] }]);
      if (action === 'tool-result') tool.resultId = MESSAGE_ID;
      expect(await first).toBeNull();
      expect(invoke).not.toHaveBeenCalled();
    },
  );

  it('keeps one dialog across galleries and suppresses stale results and cancellations', async () => {
    const { bind, current, turn } = fixture();
    const save = bind()!;
    let done!: (value: boolean) => void;
    invoke.mockReturnValueOnce(new Promise(resolve => { done = resolve; }));
    const first = save(active);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledOnce());
    expect(await bind(turn.tools[0].images[0])!(active)).toBe('saveBusy');
    current.mockReturnValue(null);
    done(true);
    expect(await first).toBeNull();
    current.mockReturnValue([turn]);
    invoke.mockResolvedValueOnce(false);
    expect(await save(active)).toBeNull();
    expect(await save(active)).toBe('saved');
    expect(invoke).toHaveBeenCalledTimes(3);
  });

  it('allows only known recovery guidance and never reflects native paths', async () => {
    const save = fixture().bind()!;
    digest.mockRejectedValueOnce(new Error('no digest support'));
    expect(await save(active)).toBe('saveFailed');
    expect(invoke).not.toHaveBeenCalled();
    invoke.mockRejectedValueOnce('Choose a new local file with the suggested extension.');
    expect(await save(active)).toBe('chooseNew');
    invoke.mockRejectedValueOnce('This image is too large, incomplete or unsupported.');
    expect(await save(active)).toBe('invalidImage');
    invoke.mockRejectedValueOnce('/private/error.log');
    expect(await save(active)).toBe('saveFailed');
  });

  it('rejects malformed IDs, oversized UTF-8 call IDs, noncanonical digests and malformed results', async () => {
    for (const change of [{ sessionId: '' }, { messageId: 'pending' }, { expectedWorkspace: '' },
      { callId: '' }, { callId: '\u0000' }, { callId: 'x\n' }, { callId: '😀'.repeat(129) }]) {
      await expect(saveChatImage({ ...owner, ...change }, sha256)).rejects.toThrow('Reopen');
    }
    await expect(saveChatImage(owner, sha256.toUpperCase())).rejects.toThrow('Reopen');
    expect(invoke).not.toHaveBeenCalled();
    invoke.mockResolvedValueOnce('saved');
    const target = { ...owner, callId: '😀'.repeat(128), path: '/untrusted.md', bytes: data };
    await expect(saveChatImage(target, sha256)).rejects.toThrow('Could not confirm');
    expect(invoke).toHaveBeenCalledExactlyOnceWith('save_chat_image', { ...owner, callId: target.callId, sha256 });
  });
});
