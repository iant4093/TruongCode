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
