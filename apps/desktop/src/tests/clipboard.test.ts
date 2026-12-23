// Shared clipboard helpers: async Clipboard API first, hidden-textarea
// `execCommand('copy')` fallback for Copy; host `read_clipboard_text` command
// first (WKWebView cannot read the clipboard from JS) with the async Clipboard
// API fallback for Paste reads.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { copyToClipboard, readClipboardText } from '../lib/clipboard';

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('copyToClipboard', () => {
  it('retires a stale copy before a delayed clipboard rejection can start a fallback', async () => {
    let active = false;
    let reject!: (reason: Error) => void;
    const writeText = vi.fn(() => new Promise<void>((_, fail) => { reject = fail; }));
    const createElement = vi.fn();
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    vi.stubGlobal('document', { createElement });
    await expect(copyToClipboard('stale', () => active)).resolves.toBe(false);
    expect(writeText).not.toHaveBeenCalled();
    active = true;
    const copy = copyToClipboard('text', () => active);
    expect(writeText).toHaveBeenCalledExactlyOnceWith('text');
    active = false;
    reject(new Error('permission denied'));
    await expect(copy).resolves.toBe(false);
    expect(createElement).not.toHaveBeenCalled();
  });

  it('removes the hidden textarea when the page changes during selection or the fallback throws', async () => {
    let active = true;
    const execCommand = vi.fn(() => { throw new Error('denied'); });
    const area = {
      value: '', style: {}, setAttribute: vi.fn(), remove: vi.fn(),
      select: vi.fn().mockImplementationOnce(() => { active = false; }),
    };
    vi.stubGlobal('navigator', {});
    vi.stubGlobal('document', { createElement: () => area, body: { appendChild: vi.fn() }, execCommand });
    await expect(copyToClipboard('text', () => active)).resolves.toBe(false);
    expect(execCommand).not.toHaveBeenCalled();
    expect(area.remove).toHaveBeenCalledTimes(1);
    await expect(copyToClipboard('text')).resolves.toBe(false);
    expect(execCommand).toHaveBeenCalledOnce();
    expect(area.remove).toHaveBeenCalledTimes(2);
  });

  it.each(['source', 'window'])('retires a delayed %s fallback after focus leaves and returns', async (where) => {
    let reject!: (reason: Error) => void;
    const host = new EventTarget();
    const source = Object.assign(new EventTarget(), { ownerDocument: { defaultView: host } });
    const createElement = vi.fn();
    vi.stubGlobal('navigator', { clipboard: { writeText: () => new Promise((_, fail) => { reject = fail; }) } });
    vi.stubGlobal('document', { createElement });
    const copy = copyToClipboard('text', () => true, source as unknown as HTMLElement);
    const blurred = where === 'window' ? host : source;
    blurred.dispatchEvent(new Event('blur'));
    blurred.dispatchEvent(new Event('focus'));
    reject(new Error('denied'));
    await expect(copy).resolves.toBe(false);
    expect(createElement).not.toHaveBeenCalled();
  });

  it.each(['normal', 'selection', 'command', 'throw', 'removed'])(
    'only restores the exact live source while its fallback owns focus (%s)', async (mode) => {
      const source = Object.assign(new EventTarget(), {
        ownerDocument: { defaultView: null }, focus: vi.fn(), isConnected: true,
      });
      const page = { activeElement: source as unknown, body: { appendChild: vi.fn() } };
      const area = {
        value: '', style: {}, setAttribute: vi.fn(), remove: vi.fn(),
        focus: () => { page.activeElement = area; },
        select: () => { if (mode === 'selection') page.activeElement = {}; },
      };
      const execCommand = vi.fn(() => {
        if (mode === 'command') page.activeElement = {};
        if (mode === 'removed') source.isConnected = false;
        if (mode === 'throw') throw new Error('denied');
        return true;
      });
      vi.stubGlobal('navigator', {});
      vi.stubGlobal('document', Object.assign(page, { createElement: () => area, execCommand }));
      const guard = vi.fn((fallback?: HTMLTextAreaElement) => page.activeElement === (fallback ?? source));
      const copied = await copyToClipboard('test', guard, source as unknown as HTMLElement);
      expect(guard.mock.calls.some(([fallback]) => Object.is(fallback, area))).toBe(true);
      expect(execCommand).toHaveBeenCalledTimes(mode === 'selection' ? 0 : 1);
      expect(copied).toBe(mode !== 'throw' && mode !== 'selection');
      expect(source.focus).toHaveBeenCalledTimes(mode === 'normal' || mode === 'throw' ? 1 : 0);
      expect(area.remove).toHaveBeenCalledOnce();
    },
  );

  it('uses the async Clipboard API when it is available', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    await expect(copyToClipboard('hello')).resolves.toBe(true);
    expect(writeText).toHaveBeenCalledWith('hello');
  });

  it('falls back to a hidden textarea when the Clipboard API rejects', async () => {
    const writeText = vi.fn().mockRejectedValue(new Error('permission denied'));
    const area = {
      value: '',
      style: {} as Record<string, string>,
      setAttribute: vi.fn(),
      select: vi.fn(),
      remove: vi.fn(),
    };
    const appendChild = vi.fn();
    const execCommand = vi.fn(() => true);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    vi.stubGlobal('document', {
      createElement: vi.fn(() => area),
      body: { appendChild },
      execCommand,
    });

    await expect(copyToClipboard('fallback text')).resolves.toBe(true);
    expect(writeText).toHaveBeenCalledWith('fallback text');
    expect(area.value).toBe('fallback text');
    expect(area.setAttribute).toHaveBeenCalledWith('readonly', '');
    expect(area.select).toHaveBeenCalled();
    expect(appendChild).toHaveBeenCalledWith(area);
    expect(execCommand).toHaveBeenCalledWith('copy');
    expect(area.remove).toHaveBeenCalled();
  });

  it('passes exact text to the async API but never copies a normalized fallback value', async () => {
    const text = 'x\r\ny  \r';
    const writeText = vi.fn().mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error('blocked'));
    const area = {
      get value() { return text.replace(/\r\n?/g, '\n'); },
      set value(_value: string) { /* A browser textarea normalizes newlines. */ },
      remove: vi.fn(), focus: vi.fn(),
    };
    const page = { createElement: vi.fn(() => area), body: { appendChild: vi.fn() }, execCommand: vi.fn() };
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    vi.stubGlobal('document', page);
    await expect(copyToClipboard(text, undefined, undefined, { exact: true })).resolves.toBe(true);
    expect(writeText).toHaveBeenCalledExactlyOnceWith(text);
    expect(page.createElement).not.toHaveBeenCalled();
    await expect(copyToClipboard(text, undefined, undefined, { exact: true })).resolves.toBe(false);
    expect(area.focus).not.toHaveBeenCalled();
    expect(page.body.appendChild).not.toHaveBeenCalled();
    expect(page.execCommand).not.toHaveBeenCalled();
    expect(area.remove).toHaveBeenCalledOnce();
  });

  it.each(['exact', 'truncated', 'modified', 'blur'])(
    'checks that the fallback still selects the complete original value (%s)', async (mode) => {
      const text = 'one\n🌒\n';
      const page = { activeElement: null as unknown, body: { appendChild: vi.fn() } };
      const area = {
        value: '', selectionStart: 0, selectionEnd: 0, style: {}, setAttribute: vi.fn(), remove: vi.fn(),
        focus: () => { page.activeElement = area; },
        select: () => {
          area.selectionEnd = mode === 'truncated' ? 2 : text.length;
          if (mode === 'modified') area.value = 'two\n🌒\n';
          if (mode === 'blur') page.activeElement = {};
        },
      };
      const execCommand = vi.fn(() => true);
      vi.stubGlobal('navigator', {});
      vi.stubGlobal('document', Object.assign(page, { createElement: () => area, execCommand }));
      const source = Object.assign(new EventTarget(), { ownerDocument: { defaultView: null } });
      await expect(copyToClipboard(text, undefined, source as unknown as HTMLElement, { exact: true }))
        .resolves.toBe(mode === 'exact');
      expect(execCommand).toHaveBeenCalledTimes(mode === 'exact' ? 1 : 0);
      expect(area.remove).toHaveBeenCalledOnce();
    },
  );

  it('reports failure when both the Clipboard API and the DOM fallback fail', async () => {
    vi.stubGlobal('navigator', {
      clipboard: { writeText: vi.fn().mockRejectedValue(new Error('denied')) },
    });
    vi.stubGlobal('document', {
      createElement: vi.fn(() => {
        throw new Error('no DOM');
      }),
      body: { appendChild: vi.fn() },
      execCommand: vi.fn(() => false),
    });
    await expect(copyToClipboard('nope')).resolves.toBe(false);
  });

  it('reports failure with neither a Clipboard API nor a DOM', async () => {
    vi.stubGlobal('navigator', {});
    await expect(copyToClipboard('nope')).resolves.toBe(false);
  });
});

describe('readClipboardText', () => {
  it('prefers the Tauri host command inside the app (WKWebView cannot read JS clipboard)', async () => {
    const invoke = vi.fn().mockResolvedValue('from-pbpaste');
    vi.stubGlobal('window', { __TAURI_INTERNALS__: { invoke } });
    const readText = vi.fn().mockResolvedValue('from-navigator');
    vi.stubGlobal('navigator', { clipboard: { readText } });
    await expect(readClipboardText()).resolves.toBe('from-pbpaste');
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', {}, undefined);
    expect(readText).not.toHaveBeenCalled();
  });

  it('falls back to navigator.clipboard when the host command rejects', async () => {
    const invoke = vi.fn().mockRejectedValue('Reading the clipboard is not supported');
    vi.stubGlobal('window', { __TAURI_INTERNALS__: { invoke } });
    const readText = vi.fn().mockResolvedValue('from-navigator');
    vi.stubGlobal('navigator', { clipboard: { readText } });
    await expect(readClipboardText()).resolves.toBe('from-navigator');
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', {}, undefined);
    expect(readText).toHaveBeenCalled();
  });

  it.each(['fulfilled', 'rejected', 'unsupported'])(
    'does not retry or return a late native read after the source changes (%s)', async (outcome) => {
      let resolve!: (text: string | null) => void;
      let reject!: (e: Error) => void;
      const invoke = vi.fn(() => new Promise<string | null>((ok, fail) => { resolve = ok; reject = fail; }));
      const readText = vi.fn().mockResolvedValue('unrelated');
      vi.stubGlobal('window', { __TAURI_INTERNALS__: { invoke } });
      vi.stubGlobal('navigator', { clipboard: { readText } });
      let current = false;
      await expect(readClipboardText(() => current)).resolves.toBeNull();
      expect(invoke).not.toHaveBeenCalled();
      current = true;
      const value = readClipboardText(() => current);
      expect(invoke).toHaveBeenCalledExactlyOnceWith('read_clipboard_text', {}, undefined);
      current = false;
      if (outcome === 'rejected') reject(new Error('denied'));
      else resolve(outcome === 'fulfilled' ? 'stale' : null);
      await expect(value).resolves.toBeNull();
      expect(readText).not.toHaveBeenCalled();
    },
  );

  it('discards an already pending navigator read if the original editor is gone', async () => {
    let done!: (text: string) => void;
    const readText = vi.fn(() => new Promise<string>((resolve) => { done = resolve; }));
    vi.stubGlobal('navigator', { clipboard: { readText } });
    let current = true;
    const value = readClipboardText(() => current);
    expect(readText).toHaveBeenCalledOnce();
    current = false;
    done('old field');
    await expect(value).resolves.toBeNull();
  });

  it('uses the async Clipboard API in a plain browser preview', async () => {
    vi.stubGlobal('navigator', {
      clipboard: { readText: vi.fn().mockResolvedValue('browser text') },
    });
    await expect(readClipboardText()).resolves.toBe('browser text');
  });

  it('returns null when the browser read is rejected or unavailable', async () => {
    vi.stubGlobal('navigator', {
      clipboard: { readText: vi.fn().mockRejectedValue(new Error('denied')) },
    });
    await expect(readClipboardText()).resolves.toBeNull();
    vi.stubGlobal('navigator', {});
    await expect(readClipboardText()).resolves.toBeNull();
  });

  it('surfaces the host error path as null when the WebView fallback also fails', async () => {
    const invoke = vi.fn().mockRejectedValue('The clipboard is larger than 1 MiB');
    vi.stubGlobal('window', { __TAURI_INTERNALS__: { invoke } });
    vi.stubGlobal('navigator', {
      clipboard: { readText: vi.fn().mockRejectedValue(new Error('denied')) },
    });
    await expect(readClipboardText()).resolves.toBeNull();
  });
});
