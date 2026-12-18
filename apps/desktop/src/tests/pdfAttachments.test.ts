// @vitest-environment jsdom
import { expect, it } from 'vitest';
import { buildTurnsFromMessages } from '../lib/ledger';
import { beginOptimisticTurn, initialState } from '../lib/workbench';
import {
  sameComposerOrigin, clipboardAttachmentFiles, droppedFiles, stageAttachmentFiles, stageAttachments,
  attachmentInputs, MAX_PDF_BYTES, DOCUMENT_ERRORS, displayDocumentName,
} from '../lib/attachments';

const raw = '%PDF-1.7\nhello\n%%EOF';
const pdf = { media_type: 'application/pdf' as const, name: 'notes.pdf', data: btoa(raw), size: raw.length };
const id = (i: number) => String(i);

it('accepts PDF files on paste and drop, skips spoofed MIME and rejects bad signatures', async () => {
  const good = new File([raw], 'notes.pdf', { type: 'application/pdf' });
  const fake = new File(['oops'], 'fake.pdf', { type: 'application/pdf' });
  const renamed = new File([raw], 'renamed.pdf', { type: 'text/plain' });
  const transfer = { files: [good, fake, renamed] };
  expect(clipboardAttachmentFiles(transfer)).toEqual([good, fake]);
  const staged = await stageAttachmentFiles([], droppedFiles(transfer), id);
  expect(staged.errors).toEqual([DOCUMENT_ERRORS.invalid, DOCUMENT_ERRORS.type]);
  expect(attachmentInputs(staged.attachments)).toEqual([{ media_type: pdf.media_type, name: pdf.name, data: pdf.data }]);
});

it('bounds count, individual PDF size and mixed image plus document size', () => {
  const many = stageAttachments([], Array(9).fill(pdf), id);
  expect(many.attachments).toHaveLength(8);
  expect(many.errors).toContain(DOCUMENT_ERRORS.tooMany);
  expect(stageAttachments([], [{ ...pdf, size: MAX_PDF_BYTES + 1 }], id).errors).toContain(DOCUMENT_ERRORS.tooLarge);
  const mixed = stageAttachments([], [
    { ...pdf, size: MAX_PDF_BYTES },
    { media_type: 'image/png', size: 5 * 1024 * 1024, data: 'iVBORw0KGgo=', name: 'big.png' },
  ], id);
  expect(mixed.attachments).toHaveLength(1);
  expect(mixed.errors).toContain(DOCUMENT_ERRORS.totalTooLarge);
  expect(displayDocumentName('a'.repeat(119) + '🦀.pdf')).toBe('a'.repeat(119) + '🦀');
});

it('restores PDF-only and mixed turns in order without indexing document data', () => {
  const image = { media_type: 'image/png', data: 'iVBORw0KGgo=', name: 'img.png' };
  for (const files of [[pdf], [pdf, image, { ...pdf, name: 'other.pdf' }]]) {
    const live = beginOptimisticTurn(initialState(), '', 1, files).turns[0].request!;
    const saved = buildTurnsFromMessages([{
      id: 'u', session_id: 's', role: 'user', created_at: 1,
      parts: files.map((file) => file.media_type === 'application/pdf' ? { type: 'document', ...file } : { type: 'image', ...file }),
    }])[0].request!;
    expect(saved.attachments).toEqual(live.attachments);
    expect(saved.attachments?.map((part) => part.name)).toEqual(files.map((file) => file.name));
    expect(JSON.stringify(saved)).not.toContain(pdf.data);
    expect(saved.images?.length ?? 0).toBe(files.length === 1 ? 0 : 1);
  }
});

it('isolates asynchronous staging and failed sends across workspaces and sessions', () => {
  const origin = { workspacePath: '/app', activeSessionId: null };
  expect(sameComposerOrigin(origin, { ...origin })).toBe(true);
  expect(sameComposerOrigin(origin, { ...origin, workspacePath: '/other' })).toBe(false);
  const saved = { ...origin, activeSessionId: 'a' };
  expect(sameComposerOrigin(origin, saved)).toBe(false);
  expect(sameComposerOrigin(saved, { ...saved, activeSessionId: 'b' })).toBe(false);
  expect(sameComposerOrigin(saved, { ...saved, workspacePath: '/other' })).toBe(false);
});
