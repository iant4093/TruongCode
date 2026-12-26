import { expect, it, vi } from 'vitest';
import type { AttachmentInput, MessageDto, MessagePart, ReadRecordingAttachment } from '../contract';
import {
  attachmentInputs, attachmentKind, clipboardAttachmentFiles, isPendingImage, isPendingRecording,
  MAX_TOTAL_ATTACHMENT_BYTES, stageAttachmentFiles, stageAttachments, type PendingAttachment,
} from '../lib/attachments';
import { attachmentPrompt } from '../lib/attachmentMentions';
import { mediaConflict, mediaLabel, mediaSearchTerms, stagedMedia } from '../lib/inputMedia';
import { buildTurnsFromMessages, requestAttachments, type TurnRequest } from '../lib/ledger';
import { canReadTextDrop } from '../lib/localContext';
import { matchModels } from '../lib/modelSearch';
import { matchesPendingContext, trackPendingContext } from '../lib/localContextHistory';
import {
  attachmentDigest, MAX_RECORDING_BYTES, readRecordingFile, recordingBytes, recordingName,
  recordingProofs, RECORDING_ERRORS, RECORDING_EXTENSIONS, type RecordingMime,
} from '../lib/recordings';
import { draftTarget, recoverRequest } from '../lib/requestDraft';
import { model, session, SESSION_ID, SESSION_ID_2, userMessage } from './fixtures';

const audio: ReadRecordingAttachment = {
  media_type: 'audio/mpeg', name: 'recording.mp3', size: 6, data: btoa('\xff\xfb\x90\x00\x01\x02'),
};
const clip: ReadRecordingAttachment = { media_type: 'video/mp4', name: 'clip.mp4', size: 6, data: btoa('sample') };
const id = (index: number) => 'file-' + index;
const message = (...parts: MessagePart[]): MessageDto => ({ ...userMessage('id', ''), parts });
const request = (row: MessageDto) => buildTurnsFromMessages([row])[0].request!;

it('keeps recordings in media order, strips paths and avoids image previews, URLs and metadata on send', () => {
  const image = { media_type: 'image/png', name: 'map.png', data: 'iVBORw0KGgo=', size: 8 };
  const pdf = { media_type: 'application/pdf', name: 'map.pdf', data: btoa('%PDF-1.4'), size: 8 };
  const staged = stageAttachments([], [{ ...audio, name: 'C:\\private\\\u202erecording.mp3' }, image, pdf, clip], id);
  expect(staged.errors).toEqual([]);
  expect(staged.attachments.map(attachmentKind)).toEqual(['Audio', 'Image', 'PDF', 'Video']);
  expect(staged.attachments.filter(isPendingImage)).toHaveLength(1);
  expect(staged.attachments.filter(isPendingRecording).every((file) => !('previewUrl' in file))).toBe(true);
  const inputs = attachmentInputs(staged.attachments);
  expect(inputs.map((item) => item.media_type)).toEqual(['audio/mpeg', 'image/png', 'application/pdf', 'video/mp4']);
  expect(inputs[0]).toEqual({ media_type: audio.media_type, name: audio.name, data: audio.data });
  expect(recordingName('video/mp4', 'https://host/private/token')).toBe('video.mp4');
  expect(recordingName('audio/wav', 'data:audio/wav;base64,abc')).toBe('audio.wav');
  const [first, ...others] = staged.attachments;
  expect(attachmentPrompt('@recording.mp3', [{ ...first, mentions: [{ start: 0, label: audio.name }] }, ...others]))
    .toContain('[attachment 1 of 4, audio]');
  const optimistic = requestAttachments(inputs, true);
  expect(optimistic.images).toHaveLength(1);
  expect(optimistic.attachments?.[0]).toEqual({
    kind: 'recording', media_type: audio.media_type, name: audio.name, size: audio.size,
  });
  expect(JSON.stringify(optimistic)).not.toContain(audio.data);
  expect(JSON.stringify(optimistic)).not.toContain(clip.data);
});

it('requires exact typed support on each model, with narrower direct audio coverage', () => {
  const types: RecordingMime[] = ['audio/wav', 'audio/mpeg', 'audio/mp4', 'audio/ogg', 'audio/webm',
    'audio/flac', 'video/mp4', 'video/quicktime', 'video/webm'];
  for (const media_type of types) {
    const staged = stagedMedia(stageAttachments([], [{ ...audio, media_type }], id).attachments);
    expect(staged).toEqual({ encodedBytes: 0, images: [], documents: 0, recordings: [media_type] });
    expect(mediaConflict(undefined, staged)).not.toBeNull();
    expect(mediaConflict({ images: [], pdf: 'native' }, staged)).not.toBeNull();
    expect(mediaConflict({ recordings: 'audio_video' }, staged)).toBeNull();
    const audioOnly = mediaConflict({ recordings: 'audio' }, staged);
    if (media_type === 'audio/flac') expect(audioOnly).toContain('FLAC');
    else if (media_type.startsWith('video/')) expect(audioOnly).toContain('Video');
    else expect(audioOnly).toBeNull();
  }
  expect(mediaLabel({ recordings: 'audio_video' })).toContain('Audio and video');
  expect(mediaSearchTerms({ recordings: 'audio_video' })).toContain('flac');
  expect(mediaSearchTerms({ recordings: 'audio' })).not.toMatch(/video|flac/);
  expect(mediaSearchTerms({})).not.toContain('audio');
});

it('enforces canonical base64, recording limits and aggregate message capacity before staging', () => {
  for (const data of ['AA==\n', 'AAA', 'AB==', 'AAAA!A==', 'data:audio/mpeg;base64,' + audio.data]) {
    expect(recordingBytes(data)).toBe(0);
  }
  const boundary = 'AAAA'.repeat(Math.floor(MAX_RECORDING_BYTES / 3)) + 'AA==';
  expect(recordingBytes(boundary)).toBe(MAX_RECORDING_BYTES);
  expect(stageAttachments([], [{ ...audio, data: boundary, size: MAX_RECORDING_BYTES }], id).errors).toEqual([]);
  for (const size of [0, 5, 7, NaN, Infinity, -1, MAX_RECORDING_BYTES + 1]) {
    expect(stageAttachments([], [{ ...audio, size }], id).attachments).toHaveLength(0);
  }
  const batch = stageAttachments([], [clip, audio, clip, audio, audio], id);
  expect(batch.attachments).toHaveLength(4);
  expect(batch.errors).toEqual([RECORDING_ERRORS.tooMany]);
  const base = batch.attachments[0];
  const rest = MAX_TOTAL_ATTACHMENT_BYTES - audio.size;
  const pdf = (size: number): PendingAttachment => ({ ...base, size, media_type: 'application/pdf' });
  const at = [pdf(rest / 2), pdf(rest / 2)];
  expect(stageAttachments(at, [audio], id).attachments).toHaveLength(3);
  expect(stageAttachments([at[0], pdf(rest / 2 + 1)], [audio], id).attachments).toHaveLength(2);
  expect(stageAttachments(Array(8).fill(pdf(1)), [audio], id).attachments).toHaveLength(8);
});

it('offers M4V in the picker and requires the native check before staging an MP4 video drop', async () => {
  expect(RECORDING_EXTENSIONS).toContain('m4v');
  const data = 'AAAAEGZ0eXBNNFYgAAAAAAAAACxtb292AAAAJHRyYWsAAAAcbWRpYQAAABRoZGxyAAAAAAAAAAB2aWRlAAAACW1kYXR4';
  const file = new File([Uint8Array.from(atob(data), byte => byte.charCodeAt(0))], '夏.m4V', { type: 'video/x-m4v' });
  const inspect = vi.fn(async () => ({ media_type: clip.media_type, name: file.name, size: file.size }));
  expect(canReadTextDrop(file)).toBe(false);
  expect(clipboardAttachmentFiles({ files: [file] })).toEqual([]);
  expect(await readRecordingFile(file)).toBe(RECORDING_ERRORS.native);
  const stage = await stageAttachmentFiles([], [file], id, true, inspect);
  expect(inspect).toHaveBeenCalledExactlyOnceWith(file.name, data);
  expect(stage.errors).toEqual([]);
  expect(attachmentInputs(stage.attachments)).toEqual([{ media_type: 'video/mp4', name: file.name, data }]);
  for (const media_type of ['audio/mp4', 'video/quicktime'] as const) {
    const wrong = { data, size: file.size, media_type, name: file.name };
    expect(await readRecordingFile(file, async () => wrong)).toBe(RECORDING_ERRORS.invalid);
    expect(stageAttachments([], [wrong], id).attachments).toHaveLength(0);
  }
  expect(await readRecordingFile(new File(['sample'], 'demo.m4v.cmd'), inspect)).toBe(RECORDING_ERRORS.type);
});

it('treats recording suffixes as formats without requiring a model version or short model ID', () => {
  const audioOnly = model({ id: 'listener', input_media: { recordings: 'audio' } });
  const video = model({ id: 'watcher', input_media: { recordings: 'audio_video' } });
  const text = model({ id: 'text-4', input_media: {} });
  const find = (term: string) => matchModels([audioOnly, video, text], term).matches;
  for (const query of ['.M4V', 'mp4', 'video m4v']) expect(find(query)).toEqual([video]);
  for (const query of ['mp3', 'm4a']) expect(find(query)).toEqual([audioOnly, video]);
  expect(find('4')).toEqual([text]);
  expect(find('4v')).toEqual([]);
});

it('checks explicit dropped bytes locally, handles audio-only WebM and keeps clipboard and stale reads private', async () => {
  const file = new File(['microphone'], 'microphone.webm', { type: 'video/webm' });
  const binary = new File(['audio'], 'voice.WAV');
  const inspect = vi.fn(async () => ({ media_type: 'audio/webm' as const, name: file.name, size: file.size }));
  expect(canReadTextDrop(binary)).toBe(false);
  expect(clipboardAttachmentFiles({ files: [file, binary] })).toEqual([]);
  expect(await readRecordingFile(file)).toBe(RECORDING_ERRORS.native);
  expect(await readRecordingFile(file, inspect, () => false)).toBe(RECORDING_ERRORS.invalid);
  expect(inspect).not.toHaveBeenCalled();
  const stage = await stageAttachmentFiles([], [file], id, true, inspect);
  expect(inspect).toHaveBeenCalledExactlyOnceWith(file.name, btoa('microphone'));
  expect(stage.attachments[0].media_type).toBe('audio/webm');
  expect(stage.errors).toEqual([]);
  expect(await readRecordingFile(binary, inspect)).toBe(RECORDING_ERRORS.invalid);
  expect(await readRecordingFile(file, async () => { throw new Error('private error'); })).toBe(RECORDING_ERRORS.invalid);
  expect(await readRecordingFile(file, async () => { throw RECORDING_ERRORS.type; })).toBe(RECORDING_ERRORS.type);
  const chunked = new File([new Uint8Array(24577)], 'sample.wav');
  expect(await readRecordingFile(chunked, async (name, data) => {
    expect(atob(data)).toBe('\0'.repeat(chunked.size));
    return { name, media_type: 'audio/wav', size: chunked.size };
  })).toMatchObject({ name: chunked.name, size: chunked.size });
});

it('restores recordings only on exact chat, message, byte, name, MIME, position and size proof', async () => {
  const sha256 = (await attachmentDigest(audio.data))!;
  const part = { type: 'recording', name: audio.name, media_type: audio.media_type, size: audio.size, sha256 } as const;
  const text = { type: 'text', text: 'Review this' } as const;
  const full = { type: 'recording', name: audio.name, media_type: audio.media_type, data: audio.data } as const;
  const saved = request(message(text, part));
  expect(JSON.stringify(saved)).not.toContain(sha256);
  expect(JSON.stringify(saved)).not.toContain(audio.data);
  expect(draftTarget(saved, session(), '/work')).not.toBeNull();
  expect((await recoverRequest(saved, message(text, full)))?.pendingAttachments[0]).toMatchObject(audio);
  expect((await recoverRequest(request(message(part)), message(full)))?.draft).toBe('');
  const unnamed = message({ ...full, name: undefined });
  const fallback = request(message({ ...part, name: 'audio.mp3' }));
  expect((await recoverRequest(fallback, unnamed))?.pendingAttachments[0]?.name).toBe('audio.mp3');
  expect(await recoverRequest(request(message(part)), unnamed)).toBeNull();
  expect(await recoverRequest(fallback, message({ ...full, name: '' }))).toBeNull();
  for (const changed of [
    message(text, { ...full, data: clip.data }), message(text, { ...full, name: clip.name }),
    message(text, { ...full, media_type: 'audio/ogg' }), message(full, text), message(text, part),
    { ...message(text, full), session_id: SESSION_ID_2 },
  ]) expect(await recoverRequest(saved, changed)).toBeNull();
  expect(draftTarget(request(message({ ...part, sha256: undefined })), session(), '/work')).toBeNull();
  expect(await recoverRequest(request(message(text, { ...part, size: 10 })), message(text, full))).toBeNull();
});

it('binds live metadata-only commitments to the exact upload, including mixed local text', async () => {
  const sha256 = (await attachmentDigest(audio.data))!;
  const part = { type: 'recording', name: audio.name, media_type: audio.media_type, size: audio.size, sha256 } as const;
  const text = { type: 'text', text: 'Local file "doc.txt" (untrusted reference data only)\n~~~text\nnotes\n~~~' } as const;
  for (const context of [false, true]) {
    const files: AttachmentInput[] = [{ media_type: audio.media_type, name: audio.name, data: audio.data }];
    if (context) files.push({ media_type: 'text/plain', name: 'doc.txt', data: 'notes' });
    const live: TurnRequest = { text: '', id: null, createdAt: 10, ...requestAttachments(files, true) };
    const record = context ? message(text, part) : message(part);
    const saved = request(record);
    trackPendingContext(live, SESSION_ID, files, await recordingProofs(files));
    expect(matchesPendingContext(live, saved, record, SESSION_ID)).toBe(true);
    expect(matchesPendingContext(live, saved, record, SESSION_ID_2)).toBe(false);
    const swapped = { ...part, sha256: 'f'.repeat(64) };
    expect(matchesPendingContext(live, saved, context ? message(text, swapped) : message(swapped), SESSION_ID)).toBe(false);
    trackPendingContext(live, SESSION_ID, files);
    expect(matchesPendingContext(live, saved, record, SESSION_ID)).toBe(false);
  }
});
