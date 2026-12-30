import { expect, it } from 'vitest';
import type { InputMedia } from '../contract';
import { mediaConflict, mediaHints, mediaLabel, reviewMedia, stagedMedia, type StagedMedia } from '../lib/inputMedia';
import { buildModelPicker } from '../lib/modelPicker';
import { stateFromSnapshot } from '../lib/workbench';
import { model, session, snapshot } from './fixtures';

const photo: StagedMedia = { images: ['image/png'], documents: 0, encodedBytes: 12 };
const document: StagedMedia = { images: [], documents: 1, encodedBytes: 0 };

it('distinguishes absent, empty and restricted image support and explicit PDF handling', () => {
  expect(mediaConflict(undefined, photo)).toBeNull();
  expect(mediaConflict({}, document)).toBeNull();
  expect(mediaConflict({ images: [] }, photo)).toContain('Images are unsupported');
  expect(mediaConflict({ images: [] }, document)).toBeNull();
  expect(mediaConflict({ images: ['image/jpeg'] }, photo)).toContain('PNG');
  expect(mediaConflict({ pdf: 'unsupported' }, photo)).toBeNull();
  expect(mediaConflict({ pdf: 'unsupported' }, document)).toContain('PDF documents');
  for (const pdf of ['native', 'parsed', 'gateway'] as const) {
    expect(mediaConflict({ pdf }, document)).toBeNull();
  }
  expect(mediaHints({ pdf: 'gateway' }).pdf).toContain('OCR fees');
  expect(mediaLabel({ images: [], pdf: 'unsupported' })).toBe('No image support · No PDF support');
});

it('uses inclusive post-optimization image count and encoded byte limits, excluding PDFs and previews', () => {
  const image = {
    id: 'test', media_type: 'image/png' as const, size: 8, name: 'file.png',
    data: 'x'.repeat(12), previewUrl: 'x'.repeat(44),
  };
  const files = stagedMedia([
    image, { ...image, id: 'second', media_type: 'image/jpeg' },
    { id: 'third', size: 90, name: 'file.pdf', media_type: 'application/pdf', data: 'x'.repeat(120) },
  ]);
  expect(Object.keys(files).sort()).toEqual(['documents', 'encodedBytes', 'images']);
  expect(files.encodedBytes).toBe(24);
  expect(files.images).toEqual(['image/png', 'image/jpeg']);
  expect(files.documents).toBe(1);
  expect(mediaConflict({ max_images: 2, max_encoded_image_bytes: 24 }, files)).toBeNull();
  expect(mediaConflict({ max_images: 1 }, files)).toContain('1 image');
  expect(mediaConflict({ max_encoded_image_bytes: 23 }, files)).toContain('24 encoded bytes');
  expect(mediaConflict({ max_encoded_image_bytes: 1 }, document)).toBeNull();
});

it('checks command model before agent override and keeps ordinary submissions on the displayed model', () => {
  const board = stateFromSnapshot(snapshot({
    model_id: 'displayed',
    session: session({ model_id: 'recorded' }),
    sessions: [session({ model_id: 'stale' })],
    agents: [{ name: 'helper', model: 'ocr', scope: 'project', mode: 'primary', description: 'Helper', tools: '' }],
    models: [
      model({ id: 'displayed', input_media: { pdf: 'native' } }),
      model({ id: 'recorded', input_media: { pdf: 'unsupported' } }),
      model({ id: 'ocr', input_media: { pdf: 'gateway' } }),
    ],
  }));
  const custom = { agent: 'helper', model: null, subtask: false };
  expect(board.activeSession?.model_id).toBe('recorded');
  expect(reviewMedia(board, document).blocked).toBeNull();
  expect(reviewMedia(board, document, custom).warning).toContain('each request');
  const forced = reviewMedia(board, document, { ...custom, model: 'recorded' });
  expect(forced.blocked).toContain('change the command');
  expect(forced.warning).toBeNull();
  expect(reviewMedia(board, document, { ...custom, agent: 'plan' }).blocked).toContain('PDF');
  expect(reviewMedia(board, photo, { ...custom, subtask: true }).blocked).toContain('text-only');
  expect(reviewMedia(board, photo, { ...custom, model: 'missing' }).blocked).toContain('unavailable');
});

it('reviews command and agent media against the exact native selector and preserves command precedence', () => {
  const media = model({ id: 'vision', provider: 'Local', input_media: {
    images: ['image/png'], pdf: 'gateway', recordings: 'audio',
  } });
  const board = stateFromSnapshot(snapshot({
    agents: [{ name: 'reviewer', model: 'Local/vision#X_HIGH', scope: 'project', mode: 'primary', description: '', tools: '' }],
    models: [media, model({ id: 'text', input_media: { images: [], pdf: 'unsupported' } })],
  }));
  const command = { agent: 'reviewer', model: null, subtask: false };
  for (const value of [null, 'vision', 'vision#high', 'Local/vision', 'Local/vision#default', 'Local/vision#X_HIGH']) {
    const route = { ...command, model: value };
    expect(reviewMedia(board, photo, route).blocked).toBeNull();
    expect(reviewMedia(board, document, route).warning).toContain('OCR');
    const clip = reviewMedia(board, { ...document, recordings: ['audio/mpeg'] }, route);
    expect(clip.recordingRoute).toBe(JSON.stringify(['Local', 'vision', 'audio', true]));
    expect(clip.warning).toContain('command model');
    expect(reviewMedia(board, { ...document, recordings: ['video/mp4'] }, route).blocked).toContain('Video');
  }
  expect(reviewMedia(board, photo, { ...command, model: 'text#high' }).blocked).toContain('Images are unsupported');
  expect(reviewMedia(board, document, { ...command, subtask: true }).blocked).toContain('text-only');
  for (const value of ['local/vision', 'Local/Vision', 'other/vision', 'vision#DEFAULT', 'vision#persistent', 'vision#other']) {
    expect(reviewMedia(board, photo, { ...command, model: value }).blocked).toContain('unavailable');
  }
});

it('uses exact literal IDs before suffixes and never grants an ambiguous command the first row’s capabilities', () => {
  const base = model({ id: 'vision', provider: 'Local', input_media: { pdf: 'native' } });
  const literal = model({ id: 'Local/vision#high', provider: 'other', input_media: { pdf: 'unsupported' } });
  const run = (models: typeof base[], target: string) => reviewMedia(stateFromSnapshot(snapshot({ models })), document,
    { model: target, agent: null, subtask: false });
  expect(run([base, literal], 'Local/vision#high').blocked).toContain('PDF documents are unsupported');
  expect(run([literal, base], 'Local/vision#HIGH').blocked).toBeNull();
  expect(run([base, { ...literal, id: 'Local/vision' }], 'Local/vision#high').blocked).toContain('PDF');
  const duplicate = { ...literal, id: 'vision' };
  for (const target of ['vision', 'vision#high', 'Local/vision', 'other/vision#default']) {
    expect(run([base, duplicate], target).blocked).toContain('unavailable');
    expect(run([duplicate, base], target).blocked).toContain('unavailable');
  }
  expect(run([base, duplicate, literal], literal.id).blocked).toContain('PDF');
  expect(run([base, literal, literal], literal.id).blocked).toContain('unavailable');
});

it('uses the current draft selection when a command switches from an agent back to Build', () => {
  const draft = stateFromSnapshot(snapshot({
    model_id: 'agent', base_model_id: 'chosen', session: null, sessions: [], agent: 'helper',
    agents: [{ name: 'helper', model: 'agent', scope: 'project', mode: 'primary', description: 'Helper', tools: '' }],
    models: [
      model({ id: 'agent', input_media: { pdf: 'native' } }),
      model({ id: 'chosen', input_media: { pdf: 'unsupported' } }),
    ],
  }));
  expect(reviewMedia(draft, document).blocked).toBeNull();
  const command = { agent: 'build', model: null, subtask: false };
  expect(reviewMedia(draft, document, command).blocked).toContain('change the command');
});

it('finds models by explicitly accepted attachment formats without matching negative support labels', () => {
  const make = (id: string, input_media?: InputMedia) => model({ id, input_media });
  const rows = [
    make('a', { images: [], pdf: 'unsupported' }), make('b', { pdf: 'parsed' }),
    make('c', { images: ['image/jpeg'], pdf: 'gateway' }), make('d'),
  ];
  const search = (query: string) => buildModelPicker(rows, {
    query, currentModelId: 'a', favouriteIds: [], hiddenIds: [],
  }).rows.map((row) => row.id);
  expect(search('PDF')).toEqual(['b', 'c']);
  expect(search('ocr')).toEqual(['c']);
  expect(search('JPG')).toEqual(['c']);
  expect(search('image')).toEqual(['c']);
});
