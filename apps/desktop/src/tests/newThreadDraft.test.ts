// T71 lazy new-thread draft rules: started conditions (content OR non-default
// agent/model/access choices), persisted intent record, snippets and row copy.
import { describe, expect, it } from 'vitest';
import type { AccessMode } from '../lib/accessMode';
import { draftCounts } from '../lib/draftPresentation';
import {
  NEW_THREAD_DEFAULT_AGENT,
  NEW_THREAD_DRAFT_FALLBACK_TITLE,
  NEW_THREAD_DRAFT_STORAGE_KEY,
  clearNewThreadDraftMeta,
  isNewThreadStarted,
  loadNewThreadDraftMeta,
  newThreadChoiceChanges,
  newThreadChoiceFlags,
  newThreadDraftPresentation,
  newThreadBaselineModel,
  newThreadDraftSnippet,
  parseNewThreadDraftMeta,
  sameNewThreadDraftSelection,
  saveNewThreadDraftMeta,
  type NewThreadDraftInput,
  type NewThreadDraftMeta,
  type NewThreadDraftStorage,
} from '../lib/newThreadDraft';

function storage(initial: Record<string, string> = {}): NewThreadDraftStorage & {
  data: Record<string, string>;
} {
  const data = { ...initial };
  return {
    data,
    getItem: (key) => (key in data ? (data[key] ?? null) : null),
    setItem: (key, value) => {
      data[key] = value;
    },
    removeItem: (key) => {
      delete data[key];
    },
  };
}

function input(overrides: Partial<NewThreadDraftInput> = {}): NewThreadDraftInput {
  return {
    text: '',
    imageCount: 0,
    quoteCount: 0,
    agent: NEW_THREAD_DEFAULT_AGENT,
    modelId: 'muse-ember-1.1',
    accessMode: 'ask',
    baselineModelId: 'muse-ember-1.1',
    defaultAccessMode: 'ask',
    ...overrides,
  };
}

describe('isNewThreadStarted (draft row conditions)', () => {
  it('an untouched new thread is NOT started: no sidebar/Inbox row', () => {
    expect(isNewThreadStarted(input())).toBe(false);
    expect(isNewThreadStarted(input({ text: '   \n\t ' }))).toBe(false);
    expect(newThreadChoiceChanges(input())).toEqual({ agent: false, model: false, access: false });
  });

  it('counts Build only when the automatic primary differs', () => {
    const automatic = input({ agent: 'coach', defaultAgent: 'coach' });
    const manual = input({ agent: 'build', defaultAgent: 'coach' });
    expect(isNewThreadStarted(automatic)).toBe(false);
    expect(newThreadChoiceFlags(automatic)).toEqual([]);
    expect(isNewThreadStarted(manual)).toBe(true);
    expect(newThreadChoiceFlags(manual)).toEqual(['build']);
    expect(isNewThreadStarted({ ...automatic, text: 'question' })).toBe(true);
  });

  it('typed text, staged images or quote cards start the draft', () => {
    expect(isNewThreadStarted(input({ text: 'Fix the sidebar' }))).toBe(true);
    expect(isNewThreadStarted(input({ imageCount: 1 }))).toBe(true);
    expect(isNewThreadStarted(input({ quoteCount: 2 }))).toBe(true);
    expect(isNewThreadStarted(input({ fileCount: 1 }))).toBe(true);
  });

  it('a non-default agent, model or access mode counts as "changed stuff around"', () => {
    expect(isNewThreadStarted(input({ agent: 'coach' }))).toBe(true);
    expect(isNewThreadStarted(input({ modelId: 'claude-haiku' }))).toBe(true);
    expect(isNewThreadStarted(input({ accessMode: 'acceptEdits' }))).toBe(true);
    expect(isNewThreadStarted(input({ accessMode: 'acceptAll' }))).toBe(true);
    expect(newThreadChoiceChanges(input({ agent: 'coach', modelId: 'other', accessMode: 'acceptAll' }))).toEqual({
      agent: true,
      model: true,
      access: true,
    });
    // A custom agent whose name happens to be 'build' is the default, not a change.
    expect(newThreadChoiceChanges(input({ agent: 'build' })).agent).toBe(false);
  });

  it('compares access against the effective default (legacy auto-accept on)', () => {
    expect(
      isNewThreadStarted(input({ defaultAccessMode: 'acceptAll', accessMode: 'acceptAll' })),
    ).toBe(false);
    expect(
      isNewThreadStarted(input({ defaultAccessMode: 'acceptAll', accessMode: 'ask' })),
    ).toBe(true);
    expect(
      isNewThreadStarted(input({ defaultAccessMode: 'acceptAll', accessMode: 'acceptEdits' })),
    ).toBe(true);
  });

  it('treats a model equal to the entry baseline as default and ignores an unknown baseline', () => {
    expect(newThreadChoiceChanges(input({ baselineModelId: null, modelId: 'other' })).model).toBe(false);
    expect(isNewThreadStarted(input({ baselineModelId: null }))).toBe(false);
    expect(newThreadChoiceFlags(input({ agent: 'coach', modelId: 'other', accessMode: 'acceptEdits' }))).toEqual([
      'coach',
      'other',
      'acceptEdits',
    ]);
    expect(
      newThreadChoiceFlags(input({ agent: 'coach' }), { agent: 'Agent: coach' }),
    ).toEqual(['Agent: coach']);
  });
});

describe('newThreadDraftSnippet / presentation', () => {
  it('classifies images, PDFs, text, folders and recordings from metadata alone', () => {
    const files = (['image/png', 'image/webp', 'application/pdf', 'text/plain', 'text/x-directory-list', 'audio/wav'] as const)
      .map(media_type => ({
        media_type,
        get name(): never { throw new Error('read a private name'); },
        get data(): never { throw new Error('read attachment bytes'); },
      }));
    expect(draftCounts(files, 3)).toEqual({ imageCount: 2, fileCount: 4, quoteCount: 3 });
  });

  it('keeps attachment counts with a text snippet and each choice exactly once', () => {
    expect(newThreadDraftPresentation({
      text: 'Fix the parser', imageCount: 1, fileCount: 2, quoteCount: 3,
      flags: ['2 files', 'Agent: coach', 'Agent: coach'],
    })).toEqual({ title: 'Fix the parser', detail: '1 image · 2 files · 3 quotes · Agent: coach' });
  });

  it('uses the first non-empty line collapsed and capped with an ellipsis', () => {
    expect(newThreadDraftSnippet('  \n  Fix   the sidebar\nsecond line')).toBe('Fix the sidebar');
    expect(newThreadDraftSnippet('', 20)).toBe('');
    expect(newThreadDraftSnippet('x'.repeat(100), 12)).toBe(`${'x'.repeat(11)}…`);
  });

  it('shows the snippet for text drafts and a fallback title for choice/staged-only drafts', () => {
    expect(newThreadDraftPresentation({ text: 'Hello there', imageCount: 0, quoteCount: 0 })).toEqual({
      title: 'Hello there',
      detail: '',
    });
    expect(
      newThreadDraftPresentation({
        text: '',
        imageCount: 2,
        quoteCount: 1,
        flags: ['Accept edits'],
      }),
    ).toEqual({
      title: NEW_THREAD_DRAFT_FALLBACK_TITLE,
      detail: '2 images · 1 quote · Accept edits',
    });
    expect(newThreadDraftPresentation({ text: '', imageCount: 0, quoteCount: 0 })).toEqual({
      title: NEW_THREAD_DRAFT_FALLBACK_TITLE,
      detail: '',
    });
  });
});

describe('new-thread intent persistence (truongcode.ui.newThreadDraft.v1)', () => {
  const meta: NewThreadDraftMeta = {
    agent: 'coach',
    modelId: 'claude-haiku',
    baselineModelId: 'muse-ember-1.1',
    accessMode: 'acceptEdits' as AccessMode,
  };

  it('validates the record: access mode required, agent defaults to build, model trimmed', () => {
    expect(parseNewThreadDraftMeta({ version: 1, ...meta })).toEqual(meta);
    expect(parseNewThreadDraftMeta({ version: 1, agent: ' ', modelId: ' m ', accessMode: 'ask' })).toEqual({
      agent: 'build',
      modelId: 'm',
      baselineModelId: '',
      accessMode: 'ask',
    });
    expect(
      parseNewThreadDraftMeta({
        version: 1,
        agent: 'coach',
        modelId: 'm',
        baselineModelId: ' b ',
        accessMode: 'ask',
      }),
    ).toEqual({ agent: 'coach', modelId: 'm', baselineModelId: 'b', accessMode: 'ask' });
    expect(parseNewThreadDraftMeta({ version: 1, agent: 'coach', modelId: 'm' })).toBeNull();
    expect(parseNewThreadDraftMeta({ version: 1, agent: 'coach', modelId: 'm', accessMode: 'bogus' })).toBeNull();
    expect(parseNewThreadDraftMeta({ version: 2, ...meta })).toBeNull();
    expect(parseNewThreadDraftMeta([meta])).toBeNull();
  });

  it('round-trips save/load and clears the record', () => {
    const store = storage();
    expect(loadNewThreadDraftMeta(store)).toBeNull();
    expect(saveNewThreadDraftMeta(meta, store)).toBe(true);
    expect(JSON.parse(store.data[NEW_THREAD_DRAFT_STORAGE_KEY] ?? '{}')).toEqual({
      version: 1,
      ...meta,
    });
    expect(loadNewThreadDraftMeta(store)).toEqual(meta);
    expect(clearNewThreadDraftMeta(store)).toBe(true);
    expect(loadNewThreadDraftMeta(store)).toBeNull();
    expect(store.data[NEW_THREAD_DRAFT_STORAGE_KEY]).toBeUndefined();
  });

  it('treats corrupt/blocked storage as no record and never throws', () => {
    expect(loadNewThreadDraftMeta(storage({ [NEW_THREAD_DRAFT_STORAGE_KEY]: '{bad' }))).toBeNull();
    expect(loadNewThreadDraftMeta(storage({ [NEW_THREAD_DRAFT_STORAGE_KEY]: 'null' }))).toBeNull();
    expect(loadNewThreadDraftMeta(null)).toBeNull();
    const throwing: NewThreadDraftStorage = {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('blocked');
      },
      removeItem: () => {
        throw new Error('blocked');
      },
    };
    expect(loadNewThreadDraftMeta(throwing)).toBeNull();
    expect(saveNewThreadDraftMeta(meta, throwing)).toBe(false);
    expect(clearNewThreadDraftMeta(throwing)).toBe(false);
  });

  it('compares selections (same when agent/model/access match)', () => {
    expect(sameNewThreadDraftSelection(meta, { ...meta })).toBe(true);
    expect(sameNewThreadDraftSelection(meta, { ...meta, agent: 'build' })).toBe(false);
    expect(sameNewThreadDraftSelection(meta, { ...meta, modelId: 'other' })).toBe(false);
    expect(sameNewThreadDraftSelection(meta, { ...meta, accessMode: 'ask' })).toBe(false);
    expect(sameNewThreadDraftSelection(meta, { ...meta, baselineModelId: 'other' })).toBe(false);
    expect(sameNewThreadDraftSelection(null, null)).toBe(true);
    expect(sameNewThreadDraftSelection(null, meta)).toBe(false);
  });

  it('picks the effective baseline: persisted meta baseline → live baseline → current model', () => {
    expect(newThreadBaselineModel(meta, 'live', 'current')).toBe('muse-ember-1.1');
    expect(newThreadBaselineModel({ ...meta, baselineModelId: '' }, 'live', 'current')).toBe('live');
    expect(newThreadBaselineModel({ ...meta, baselineModelId: '' }, null, 'current')).toBe('current');
    expect(newThreadBaselineModel(null, null, 'current')).toBe('current');
  });
});
