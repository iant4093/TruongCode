// @vitest-environment jsdom
// T34: contract-level wire shape for image attachments — `sendPrompt` keeps
// the text-only invoke payload byte-identical, adds `attachments` only when
// present, `readImageAttachment` forwards the path, and `pickImageFiles` opens
// the native multi-select image dialog with the documented filters.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn(), save: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import {
  pickImageFiles,
  pickPdfFiles,
  readPdfAttachment,
  readImageAttachment,
  sendPrompt,
  type ImageAttachmentInput,
} from '../contract';

const PNG_B64 = 'iVBORw0KGgo=';

function setTauri(present: boolean): void {
  const target = window as unknown as Record<string, unknown>;
  if (present) {
    target.__TAURI_INTERNALS__ = {};
  } else {
    delete target.__TAURI_INTERNALS__;
  }
}

beforeEach(() => {
  vi.mocked(invoke).mockReset();
  vi.mocked(open).mockReset();
  setTauri(true);
});

afterEach(() => {
  setTauri(false);
});

describe('sendPrompt attachment wire', () => {
  it('keeps the text-only payload as { prompt } without an attachments key', async () => {
    vi.mocked(invoke).mockResolvedValue({ session_id: 's1' });
    await sendPrompt('hello');
    expect(invoke).toHaveBeenCalledWith('send_prompt', { prompt: 'hello' });
    const payload = vi.mocked(invoke).mock.calls[0]?.[1] as Record<string, unknown>;
    expect(Object.keys(payload)).toEqual(['prompt']);

    vi.mocked(invoke).mockClear();
    await sendPrompt('hello', []);
    expect(invoke).toHaveBeenCalledWith('send_prompt', { prompt: 'hello' });
  });

  it('includes attachments with media_type/name/data when present', async () => {
    vi.mocked(invoke).mockResolvedValue({ session_id: 's1' });
    const attachments: ImageAttachmentInput[] = [
      { media_type: 'image/png', name: 'red.png', data: PNG_B64 },
      { media_type: 'image/jpeg', data: '/9j/4AAQ' },
    ];
    await sendPrompt('What colour is this?', attachments);
    expect(invoke).toHaveBeenCalledWith('send_prompt', {
      prompt: 'What colour is this?',
      attachments,
    });
  });

  it('allows an image-only prompt: empty prompt plus attachments', async () => {
    vi.mocked(invoke).mockResolvedValue({ session_id: 's1' });
    await sendPrompt('', [{ media_type: 'image/png', name: 'only.png', data: PNG_B64 }]);
    expect(invoke).toHaveBeenCalledWith('send_prompt', {
      prompt: '',
      attachments: [{ media_type: 'image/png', name: 'only.png', data: PNG_B64 }],
    });
  });
});

describe('readImageAttachment / pickImageFiles', () => {
  it('invokes read_image_attachment with the picked absolute path', async () => {
    const read = {
      media_type: 'image/png',
      name: 'red.png',
      data: PNG_B64,
      size: 10,
    };
    vi.mocked(invoke).mockResolvedValue(read);
    await expect(readImageAttachment('/tmp/picked/red.png')).resolves.toEqual(read);
    expect(invoke).toHaveBeenCalledWith('read_image_attachment', {
      path: '/tmp/picked/red.png',
    });
  });

  it('opens the native multi-select image picker with image filters', async () => {
    vi.mocked(open).mockResolvedValue(['/tmp/a.png', '/tmp/b.jpg']);
    await expect(pickImageFiles()).resolves.toEqual(['/tmp/a.png', '/tmp/b.jpg']);
    expect(open).toHaveBeenCalledWith({
      directory: false,
      multiple: true,
      title: 'Attach images',
      filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif'] }],
    });
  });

  it('normalizes cancel, single-string and error results without throwing', async () => {
    vi.mocked(open).mockResolvedValue(null);
    await expect(pickImageFiles()).resolves.toEqual([]);

    vi.mocked(open).mockResolvedValue('/tmp/one.png');
    await expect(pickImageFiles()).resolves.toEqual(['/tmp/one.png']);

    vi.mocked(open).mockResolvedValue(['/tmp/a.png', '', '   ']);
    await expect(pickImageFiles()).resolves.toEqual(['/tmp/a.png']);

    vi.mocked(open).mockRejectedValue(new Error('dialog failed'));
    await expect(pickImageFiles()).resolves.toEqual([]);
  });

  it('returns [] outside Tauri without calling the dialog plugin', async () => {
    setTauri(false);
    await expect(pickImageFiles()).resolves.toEqual([]);
    expect(open).not.toHaveBeenCalled();
  });
});

it('opens a PDF-only native picker and sends validated files in order', async () => {
  vi.mocked(open).mockResolvedValue(['/tmp/safe.pdf']);
  expect(await pickPdfFiles()).toEqual(['/tmp/safe.pdf']);
  expect(open).toHaveBeenCalledWith(expect.objectContaining({
    multiple: true, directory: false, filters: [{ name: 'PDF documents', extensions: ['pdf'] }],
  }));
  const pdf = { media_type: 'application/pdf', name: 'safe.pdf', data: btoa('%PDF-1.4'), size: 8 };
  vi.mocked(invoke).mockResolvedValueOnce(pdf);
  expect(await readPdfAttachment('/tmp/safe.pdf')).toEqual(pdf);
  expect(invoke).toHaveBeenCalledWith('read_pdf_attachment', { path: '/tmp/safe.pdf' });
  const attachments = [{ media_type: pdf.media_type, name: pdf.name, data: pdf.data }, { media_type: 'image/png', data: PNG_B64 }];
  await sendPrompt('', attachments);
  expect(invoke).toHaveBeenLastCalledWith('send_prompt', { prompt: '', attachments });
});
