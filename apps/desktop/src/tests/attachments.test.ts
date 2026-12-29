// @vitest-environment jsdom
// T34: image attachment staging helpers (type/size/count/total validation,
// base64/data-URL handling, file/clipboard/drop extraction, limits and copy).
import { describe, expect, it } from 'vitest';
import {
  ALLOWED_IMAGE_TYPES,
  IMAGE_ERRORS,
  MAX_IMAGE_BYTES,
  MAX_IMAGE_COUNT,
  MAX_TOTAL_IMAGE_BYTES,
  attachmentInputs,
  base64FromDataUrl,
  clipboardAttachmentFiles,
  clipboardImageFiles,
  displayImageName,
  droppedFiles,
  formatImageSize,
  imageAltText,
  imageDataUrl,
  imageMimeFromName,
  isImageFile,
  normalizeImageMime,
  pendingImageUrl,
  readImageFiles,
  removePendingImage,
  resolveImageQueueAction,
  sniffBase64ImageMime,
  stageImageFiles,
  stageImages,
  stageReadAttachments,
  toAttachmentInput,
  transferFiles,
  transferHasFiles,
  uniqueErrors,
  type IncomingImage,
  type PendingImage,
} from '../lib/attachments';
import type { ReadImageAttachment } from '../contract';

function base64(bytes: readonly number[]): string {
  return btoa(String.fromCharCode(...bytes));
}

const PNG_BYTES = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x01];
const PNG_B64 = base64(PNG_BYTES);
const JPEG_B64 = base64([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]);
const GIF_B64 = base64([...'GIF89a'].map((char) => char.charCodeAt(0)).concat([1, 0]));
const WEBP_B64 = base64(
  [...'RIFF'].map((char) => char.charCodeAt(0)).concat([0x10, 0, 0, 0], [...'WEBP'].map((char) => char.charCodeAt(0))),
);

function incoming(overrides: Partial<IncomingImage> = {}): IncomingImage {
  return {
    media_type: 'image/png',
    name: 'red.png',
    size: 10,
    data: PNG_B64,
    ...overrides,
  };
}

let nextId = 0;
function makeId(): string {
  nextId += 1;
  return `img-${nextId}`;
}

function pending(overrides: Partial<PendingImage> = {}): PendingImage {
  return {
    id: makeId(),
    media_type: 'image/png',
    name: 'red.png',
    size: 10,
    data: PNG_B64,
    previewUrl: imageDataUrl('image/png', PNG_B64),
    ...overrides,
  };
}

describe('image MIME helpers', () => {
  it('normalizes only the four allowed MIME types', () => {
    expect(ALLOWED_IMAGE_TYPES).toEqual([
      'image/png',
      'image/jpeg',
      'image/webp',
      'image/gif',
    ]);
    expect(normalizeImageMime('image/png')).toBe('image/png');
    expect(normalizeImageMime(' IMAGE/JPEG ')).toBe('image/jpeg');
    expect(normalizeImageMime('image/webp')).toBe('image/webp');
    expect(normalizeImageMime('image/gif')).toBe('image/gif');
    expect(normalizeImageMime('image/svg+xml')).toBeNull();
    expect(normalizeImageMime('image/bmp')).toBeNull();
    expect(normalizeImageMime('')).toBeNull();
    expect(normalizeImageMime(null)).toBeNull();
    expect(normalizeImageMime(undefined)).toBeNull();
  });

  it('infers a type from the filename extension as a File.type fallback', () => {
    expect(imageMimeFromName('photo.PNG')).toBe('image/png');
    expect(imageMimeFromName('/a/b/cat.jpg')).toBe('image/jpeg');
    expect(imageMimeFromName('C:\\pics\\cat.JPEG')).toBe('image/jpeg');
    expect(imageMimeFromName('pic.webp')).toBe('image/webp');
    expect(imageMimeFromName('anim.gif')).toBe('image/gif');
    expect(imageMimeFromName('notes.txt')).toBeNull();
    expect(imageMimeFromName('noext')).toBeNull();
    expect(imageMimeFromName(null)).toBeNull();
  });

  it('sniffs the image type from base64 magic bytes (same signatures as the host)', () => {
    expect(sniffBase64ImageMime(PNG_B64)).toBe('image/png');
    expect(sniffBase64ImageMime(JPEG_B64)).toBe('image/jpeg');
    expect(sniffBase64ImageMime(GIF_B64)).toBe('image/gif');
    expect(sniffBase64ImageMime(WEBP_B64)).toBe('image/webp');
    expect(sniffBase64ImageMime(base64([1, 2, 3, 4, 5, 6, 7, 8]))).toBeNull();
    expect(sniffBase64ImageMime('not base64 at all!!')).toBeNull();
    expect(sniffBase64ImageMime('')).toBeNull();
  });

  it('displays basename-only filenames and bounded byte sizes', () => {
    expect(displayImageName('C:\\Users\\me\\Pictures\\cat.jpg')).toBe('cat.jpg');
    expect(displayImageName('/tmp/../secret/photo.webp')).toBe('photo.webp');
    expect(displayImageName('bad\u0000\nname.png')).toBe('badname.png');
    expect(displayImageName('   ')).toBe('image');
    expect(displayImageName('x'.repeat(500))).toHaveLength(200);
    expect(displayImageName(undefined)).toBe('image');

    expect(formatImageSize(0)).toBe('0 B');
    expect(formatImageSize(512)).toBe('512 B');
    expect(formatImageSize(1024)).toBe('1 KB');
    expect(formatImageSize(1536)).toBe('1.5 KB');
    expect(formatImageSize(10 * 1024)).toBe('10 KB');
    expect(formatImageSize(1234567)).toBe('1.2 MB');
    expect(formatImageSize(MAX_IMAGE_BYTES)).toBe('8 MB');
    expect(imageAltText('red.png')).toBe('red.png');
    expect(imageAltText(undefined)).toBe('Attached image');
    expect(imageAltText('   ')).toBe('Attached image');
  });

  it('builds data URLs and extracts base64 payloads', () => {
    expect(imageDataUrl('image/png', PNG_B64)).toBe(`data:image/png;base64,${PNG_B64}`);
    expect(pendingImageUrl({ media_type: 'image/png', data: PNG_B64 })).toBe(
      `data:image/png;base64,${PNG_B64}`,
    );
    expect(base64FromDataUrl(`data:image/png;base64,${PNG_B64}`)).toBe(PNG_B64);
    expect(base64FromDataUrl('data:image/png;base64,')).toBeNull();
    expect(base64FromDataUrl('data:image/png,raw')).toBeNull();
    expect(base64FromDataUrl('no-comma')).toBeNull();
  });
});

describe('stageImages', () => {
  it('stages valid images with previews and attachment inputs', () => {
    const result = stageImages([], [incoming(), incoming({ media_type: 'image/jpeg', name: 'cat.jpg', data: JPEG_B64, size: 42 })], makeId);
    expect(result.errors).toEqual([]);
    expect(result.images).toHaveLength(2);
    expect(result.images[0]).toMatchObject({
      media_type: 'image/png',
      name: 'red.png',
      size: 10,
      data: PNG_B64,
      previewUrl: `data:image/png;base64,${PNG_B64}`,
    });
    expect(result.images[1].media_type).toBe('image/jpeg');
    expect(new Set(result.images.map((image) => image.id)).size).toBe(2);
    expect(attachmentInputs(result.images)).toEqual([
      { media_type: 'image/png', name: 'red.png', data: PNG_B64 },
      { media_type: 'image/jpeg', name: 'cat.jpg', data: JPEG_B64 },
    ]);
    expect(toAttachmentInput(result.images[0])).toEqual({
      media_type: 'image/png',
      name: 'red.png',
      data: PNG_B64,
    });
  });

  it('reports type, size and empty errors without staging rejected files', () => {
    const result = stageImages(
      [],
      [
        incoming({ media_type: 'image/svg+xml', name: 'x.svg' }),
        incoming({ name: 'huge.png', size: MAX_IMAGE_BYTES + 1 }),
        incoming({ name: 'empty.png', size: 0 }),
        incoming(),
      ],
      makeId,
    );
    expect(result.images.map((image) => image.name)).toEqual(['red.png']);
    expect(result.errors).toEqual([
      IMAGE_ERRORS.type,
      IMAGE_ERRORS.tooLarge,
      IMAGE_ERRORS.empty,
    ]);
  });

  it('caps at four images and keeps previously staged ones', () => {
    const existing = [pending({ name: 'a.png' }), pending({ name: 'b.png' }), pending({ name: 'c.png' })];
    const result = stageImages(
      existing,
      [incoming({ name: 'd.png' }), incoming({ name: 'e.png' }), incoming({ name: 'f.png', media_type: 'image/svg+xml' })],
      makeId,
    );
    expect(result.images.map((image) => image.name)).toEqual(['a.png', 'b.png', 'c.png', 'd.png']);
    // e.png hits the four-image cap first; f.png then fails the explicit
    // unsupported MIME even though its filename ends in `.png`.
    expect(result.errors).toEqual([IMAGE_ERRORS.tooMany, IMAGE_ERRORS.type]);

    const full = stageImages(result.images, [incoming({ name: 'e.png' })], makeId);
    expect(full.images).toHaveLength(MAX_IMAGE_COUNT);
    expect(full.errors).toEqual([IMAGE_ERRORS.tooMany]);
  });

  it('enforces the total raw size bound across staged and incoming images', () => {
    const sevenMb = pending({ name: 'seven.png', size: 7 * 1024 * 1024 });
    // 7 + 8 = 15 MiB → allowed; a further 2 MiB pushes past 16 MiB.
    const result = stageImages(
      [sevenMb],
      [
        incoming({ name: 'eight.png', size: MAX_IMAGE_BYTES }),
        incoming({ name: 'two.png', size: 2 * 1024 * 1024 }),
      ],
      makeId,
    );
    expect(result.images.map((image) => image.name)).toEqual(['seven.png', 'eight.png']);
    expect(result.errors).toEqual([IMAGE_ERRORS.totalTooLarge]);
    expect(MAX_TOTAL_IMAGE_BYTES).toBe(16 * 1024 * 1024);
  });

  it('deduplicates repeated error copy and removes pending images by id', () => {
    expect(uniqueErrors(['a', 'b', 'a', '', 'b'])).toEqual(['a', 'b']);
    const first = pending();
    const second = pending();
    expect(removePendingImage([first, second], first.id)).toEqual([second]);
    const list = [first, second];
    expect(removePendingImage(list, 'missing')).toBe(list);
  });
});

describe('resolveImageQueueAction (busy/queue interaction)', () => {
  it('blocks the text queue while a turn is running and images are staged', () => {
    expect(resolveImageQueueAction({ busy: true, locked: false, canSend: false })).toBe('block');
  });

  it('sends directly for idle Alt+Enter so images are never dropped into a queue', () => {
    expect(resolveImageQueueAction({ busy: false, locked: false, canSend: true })).toBe('send');
  });

  it('ignores locked or otherwise unsendable states', () => {
    expect(resolveImageQueueAction({ busy: false, locked: true, canSend: true })).toBe('ignore');
    expect(resolveImageQueueAction({ busy: false, locked: false, canSend: false })).toBe('ignore');
  });
});

describe('readImageFiles / stageImageFiles (drop, paste, browser picker)', () => {
  it('reads valid PNG bytes via FileReader into raw base64', async () => {
    const file = new File([new Uint8Array(PNG_BYTES)], 'red.png', { type: 'image/png' });
    const result = await readImageFiles([file]);
    expect(result.errors).toEqual([]);
    expect(result.images).toHaveLength(1);
    expect(result.images[0]).toEqual({
      media_type: 'image/png',
      name: 'red.png',
      size: PNG_BYTES.length,
      data: PNG_B64,
    });
  });

  it('rejects wrong types, mismatched content, empty and oversized files', async () => {
    const text = new File(['hello'], 'notes.txt', { type: 'text/plain' });
    const fakePng = new File(['not a png'], 'fake.png', { type: 'image/png' });
    const empty = new File([], 'empty.png', { type: 'image/png' });
    const huge = {
      name: 'huge.png',
      type: 'image/png',
      size: MAX_IMAGE_BYTES + 1,
    } as unknown as File;
    const result = await readImageFiles([text, fakePng, empty, huge]);
    expect(result.images).toEqual([]);
    expect(result.errors).toEqual([
      IMAGE_ERRORS.type,
      IMAGE_ERRORS.mismatch,
      IMAGE_ERRORS.empty,
      IMAGE_ERRORS.tooLarge,
    ]);
  });

  it('infers JPEG from the filename when File.type is empty and sniffs its magic', async () => {
    const bytes = [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];
    const file = new File([new Uint8Array(bytes)], 'photo.JPG', { type: '' });
    const result = await readImageFiles([file]);
    expect(result.errors).toEqual([]);
    expect(result.images[0]).toMatchObject({
      media_type: 'image/jpeg',
      name: 'photo.JPG',
      data: base64(bytes),
    });
  });

  it('stages files and combines read + cap errors in one result', async () => {
    const existing = [pending({ name: 'a.png' }), pending({ name: 'b.png' }), pending({ name: 'c.png' })];
    const d = new File([new Uint8Array(PNG_BYTES)], 'd.png', { type: 'image/png' });
    const e = new File([new Uint8Array(PNG_BYTES)], 'e.png', { type: 'image/png' });
    const bad = new File(['nope'], 'bad.txt', { type: 'text/plain' });
    const result = await stageImageFiles(existing, [d, e, bad], makeId);
    expect(result.images.map((image) => image.name)).toEqual(['a.png', 'b.png', 'c.png', 'd.png']);
    // Read errors (the non-image file) come first, then staging errors (cap).
    expect(result.errors).toEqual([IMAGE_ERRORS.type, IMAGE_ERRORS.tooMany]);
  });

  it('stages host-validated picker read results', () => {
    const read: ReadImageAttachment[] = [
      { media_type: 'image/png', name: 'C:\\pics\\red.png', data: PNG_B64, size: 10 },
    ];
    const result = stageReadAttachments([], read, makeId);
    expect(result.errors).toEqual([]);
    expect(result.images[0]).toMatchObject({
      media_type: 'image/png',
      name: 'red.png',
      data: PNG_B64,
      size: 10,
    });
    expect(stageReadAttachments([], [{ ...read[0], media_type: 'image/tiff' }], makeId).errors).toEqual([
      IMAGE_ERRORS.type,
    ]);
  });
});

describe('clipboard / drop extraction', () => {
  function fileOf(name: string, type: string): File {
    return new File(['x'], name, { type });
  }

  it('extracts image files from clipboard items and files, deduped', () => {
    const image = fileOf('shot.png', 'image/png');
    const text = fileOf('notes.txt', 'text/plain');
    const transfer = {
      items: [
        { kind: 'file', type: 'image/png', getAsFile: () => image },
        { kind: 'string', type: 'text/plain', getAsFile: () => null },
        { kind: 'file', type: 'text/plain', getAsFile: () => text },
      ],
      files: [image, text],
      types: ['Files', 'text/plain'],
    };
    expect(clipboardImageFiles(transfer)).toEqual([image]);
    expect(droppedFiles(transfer)).toEqual([image, text]);
    expect(transferFiles(transfer)).toEqual([image, text]);
    expect(transferHasFiles(transfer)).toBe(true);
    expect(clipboardImageFiles({ items: [{ kind: 'string', type: 'text/plain' }], files: [], types: ['text/plain'] })).toEqual([]);
    expect(transferHasFiles({ types: ['text/plain'], files: [] })).toBe(false);
    expect(transferHasFiles(null)).toBe(false);
    expect(isImageFile(image)).toBe(true);
    expect(isImageFile(fileOf('x.svg', 'image/svg+xml'))).toBe(false);
    expect(isImageFile(fileOf('x.jpg', ''))).toBe(true);
  });

  it('pairs distinct clipboard wrappers one-to-one without collapsing same-name siblings', () => {
    const file = (body: string) => new File([body], 'note.md', { type: 'text/markdown', lastModified: 12 });
    const a = file('A'), b = file('B'), extra = file('C');
    const transfer = {
      items: [a, b].map(item => ({ kind: 'file', getAsFile: () => item })),
      files: [file('A'), file('B'), extra],
    };
    const files = clipboardAttachmentFiles(transfer, true);
    expect(files).toHaveLength(3);
    expect(files[0]).toBe(a);
    expect(files[1]).toBe(b);
    expect(files[2]).toBe(extra);
    expect(clipboardAttachmentFiles(transfer)).toEqual([]);
  });

  it('uses the corresponding listed file on protected items and ignores strings and non-File lookalikes', () => {
    const a = fileOf('a.md', 'text/markdown');
    const b = fileOf('b.pdf', 'application/pdf');
    const c = fileOf('c.ts', 'video/mp2t');
    const items = [
      { kind: 'file', getAsFile: () => a },
      { kind: 'string', getAsFile: () => fileOf('hidden.txt', 'text/plain') },
      { kind: 'file', getAsFile: () => { throw new Error('Clipboard item inaccessible'); } },
      { kind: 'file', getAsFile: () => null },
    ];
    expect(clipboardAttachmentFiles({ items, files: [a, b, c] }, true).map(file => file.name))
      .toEqual(['a.md', 'b.pdf', 'c.ts']);
    expect(clipboardAttachmentFiles({ items }, true)).toEqual([a]);
    const fake = { name: a.name, type: a.type, size: a.size, lastModified: a.lastModified } as File;
    expect(clipboardAttachmentFiles({ files: [fake] }, true)).toEqual([]);
    expect(clipboardAttachmentFiles({ items: [{ kind: 'file', getAsFile: () => fake }], files: [a] }, true)[0]).toBe(a);
  });

  it('returns no files for a transfer without files', () => {
    expect(clipboardImageFiles(undefined)).toEqual([]);
    expect(droppedFiles({ files: null, items: null })).toEqual([]);
    expect(transferHasFiles({ types: ['Files'] })).toBe(true);
  });
});
