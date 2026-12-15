// Shared clipboard helper: async Clipboard API first, hidden-textarea
// `execCommand('copy')` fallback when the API is missing or rejected.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { copyToClipboard } from '../lib/clipboard';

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
