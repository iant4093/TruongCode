// Pure helpers behind T24 full-text session search: min-length/query state,
// snippet highlight segmentation (host UTF-16 offsets, safe text segments),
// match/source/session labels, and archived/pinned ordering over ranked hits.
import { describe, expect, it } from 'vitest';
import type { SearchHighlight, SessionSearchHit, SessionSearchSnippet } from '../contract';
import {
  SEARCH_DEBOUNCE_MS,
  SEARCH_MIN_QUERY_CHARS,
  SEARCH_QUERY_MAX_CHARS,
  SEARCH_RESULT_LIMIT,
  archivedSearchHitCount,
  checkedSearchPage,
  searchFilterKey,
  searchPreferenceIds,
  hiddenSearchHitCount,
  highlightSegments,
  matchCountLabel,
  matchesSearchMessage,
  searchOwnerMatches,
  searchTarget,
  normalizeSearchQuery,
  searchCharCount,
  searchProjectOptions,
  searchQueryState,
  sessionCountLabel,
  sourceLabel,
  visibleSearchHits,
} from '../lib/search';
import { mentionSearchHits } from '../lib/sessionReference';
import { assistantMessage, MESSAGE_ID, MESSAGE_ID_2, SESSION_ID, SESSION_ID_2, textPart, userMessage } from './fixtures';

const NOW = new Date(2026, 11, 15, 12, 0, 0).getTime();

function hit(overrides: Partial<SessionSearchHit> = {}): SessionSearchHit {
  return {
    id: 'hit-1',
    parent_id: null,
    title: 'Composer rollout',
    mode: 'build',
    model_id: 'muse-ember-1.1',
    workspace_path: '/work/aurora',
    created_at: NOW - 3_600_000,
    updated_at: NOW - 60_000,
    match_count: 2,
    title_matches: 1,
    message_matches: 1,
    tool_matches: 0,
    snippets: [],
    score: 1_000_021,
    ...overrides,
  };
}

function snippet(overrides: Partial<SessionSearchSnippet> = {}): SessionSearchSnippet {
  return { source: 'message', text: 'the composer toolbar', highlights: [], ...overrides };
}

describe('project options', () => {
  it('preserves exact project keys and distinguishes matching names and reserved labels', () => {
    const paths = ['C:/team/app', 'D:/team/app', '/work/demo', '/work/Demo', '/All projects'];
    const options = searchProjectOptions([...paths, paths[0]!, ''].map((path) => ({
      path, name: path.split('/').at(-1)!, updated_at: NOW, session_count: 1,
    })));
    expect([...options.keys()]).toEqual(paths);
    expect([...options.values()]).toEqual(['C:/team/app', 'D:/team/app', 'demo', 'Demo', '/All projects']);
  });
});

describe('searchQueryState / min-length rules', () => {
  it('keeps an empty or whitespace-only query on the recents list', () => {
    expect(searchQueryState('')).toBe('empty');
    expect(searchQueryState('   \t ')).toBe('empty');
  });

  it('shows the min-length hint for exactly one character', () => {
    expect(searchQueryState('c')).toBe('too-short');
    expect(searchQueryState('  c  ')).toBe('too-short');
    expect(searchQueryState('😀')).toBe('too-short');
  });

  it('runs the search for two or more characters (including non-ASCII)', () => {
    expect(searchQueryState('co')).toBe('ready');
    expect(searchQueryState(' composer ')).toBe('ready');
    expect(searchQueryState('éa')).toBe('ready');
    expect(searchQueryState('😀a')).toBe('ready');
  });

  it('counts Unicode scalar values, not UTF-16 units', () => {
    expect(searchCharCount('😀')).toBe(1);
    expect(searchCharCount('a😀b')).toBe(3);
    expect(SEARCH_MIN_QUERY_CHARS).toBe(2);
  });

  it('normalizes by trimming only and exposes sane constants', () => {
    expect(normalizeSearchQuery('  composer  ')).toBe('composer');
    expect(normalizeSearchQuery('  two  words ')).toBe('two  words');
    expect(SEARCH_QUERY_MAX_CHARS).toBe(200);
    expect(SEARCH_RESULT_LIMIT).toBe(50);
    expect(SEARCH_DEBOUNCE_MS).toBeGreaterThanOrEqual(150);
    expect(SEARCH_DEBOUNCE_MS).toBeLessThanOrEqual(200);
  });
});

describe('labels', () => {
  it('formats match counts with singular/plural and clamps junk', () => {
    expect(matchCountLabel(1)).toBe('1 match');
    expect(matchCountLabel(3)).toBe('3 matches');
    expect(matchCountLabel(0)).toBe('0 matches');
    expect(matchCountLabel(999)).toBe('999 matches');
    expect(matchCountLabel(-4)).toBe('0 matches');
    expect(matchCountLabel(Number.NaN)).toBe('0 matches');
    expect(matchCountLabel(2.9)).toBe('2 matches');
  });

  it('formats session counts tersely', () => {
    expect(sessionCountLabel(0)).toBe('0 sessions');
    expect(sessionCountLabel(1)).toBe('1 session');
    expect(sessionCountLabel(12)).toBe('12 sessions');
    expect(sessionCountLabel(Number.POSITIVE_INFINITY)).toBe('0 sessions');
  });

  it('keeps source badges to the three host source keys', () => {
    expect(sourceLabel('title')).toBe('title');
    expect(sourceLabel('message')).toBe('message');
    expect(sourceLabel('tool')).toBe('tool');
  });
});

describe('highlightSegments (safe snippet highlighting)', () => {
  it('returns one plain segment when there are no highlights', () => {
    expect(highlightSegments('the composer toolbar', [])).toEqual([
      { text: 'the composer toolbar', match: false },
    ]);
    expect(highlightSegments('', [{ start: 0, end: 4 }])).toEqual([]);
  });

  it('splits text into plain and matched runs using UTF-16 offsets', () => {
    const segments = highlightSegments('The COMPOSER needs a retry policy.', [
      { start: 4, end: 12 },
    ]);
    expect(segments).toEqual([
      { text: 'The ', match: false },
      { text: 'COMPOSER', match: true },
      { text: ' needs a retry policy.', match: false },
    ]);
  });

  it('supports multiple, unsorted and adjacent/overlapping highlights', () => {
    const text = 'one two one three one';
    expect(highlightSegments(text, [{ start: 8, end: 11 }, { start: 0, end: 3 }])).toEqual([
      { text: 'one', match: true },
      { text: ' two ', match: false },
      { text: 'one', match: true },
      { text: ' three one', match: false },
    ]);
    // Overlap and adjacency merge into one run; joining still reproduces text.
    expect(highlightSegments('abcdef', [{ start: 1, end: 3 }, { start: 2, end: 5 }])).toEqual([
      { text: 'a', match: false },
      { text: 'bcde', match: true },
      { text: 'f', match: false },
    ]);
    expect(highlightSegments('abcdef', [{ start: 1, end: 3 }, { start: 3, end: 5 }])).toEqual([
      { text: 'a', match: false },
      { text: 'bcde', match: true },
      { text: 'f', match: false },
    ]);
  });

  it('clamps out-of-range offsets and ignores malformed/empty ranges', () => {
    const text = 'composer';
    expect(
      highlightSegments(text, [
        { start: -20, end: 3 },
        { start: 6, end: 999 },
        { start: 4, end: 4 },
        { start: 8, end: 2 },
        { start: Number.NaN, end: 5 },
        { start: 0, end: Number.POSITIVE_INFINITY },
      ]),
    ).toEqual([
      { text: 'com', match: true },
      { text: 'pos', match: false },
      { text: 'er', match: true },
    ]);
    expect(highlightSegments('abc', [{ start: 1.9, end: 2.9 }])).toEqual([
      { text: 'a', match: false },
      { text: 'b', match: true },
      { text: 'c', match: false },
    ]);
  });

  it('never splits a surrogate pair when a range lands inside an emoji', () => {
    const text = '😀 composer';
    // Emoji occupies UTF-16 units 0..2; an offset of 1 points at its low half.
    const segments = highlightSegments(text, [{ start: 1, end: 2 }]);
    expect(segments).toEqual([
      { text: '😀', match: true },
      { text: ' composer', match: false },
    ]);
    expect(segments.map((segment) => segment.text).join('')).toBe(text);
    // A zero-width range inside the pair widens to the whole emoji.
    expect(highlightSegments(text, [{ start: 1, end: 1 }])).toEqual([
      { text: '😀', match: true },
      { text: ' composer', match: false },
    ]);
  });

  it('renders markup-looking text as plain text, never HTML', () => {
    const text = 'use <script>alert("x")</script> and composer';
    const start = text.indexOf('composer');
    const segments = highlightSegments(text, [{ start, end: start + 8 }]);
    const matched = segments.filter((segment) => segment.match).map((segment) => segment.text);
    expect(matched).toEqual(['composer']);
    expect(segments.map((segment) => segment.text).join('')).toBe(text);
    expect(segments.some((segment) => segment.text.includes('<script>'))).toBe(true);
    // Nothing is interpreted: the helper only returns text runs + a match flag.
    expect(segments.every((segment) => typeof segment.text === 'string')).toBe(true);
  });

  it('preserves the exact original text when joining any output segments', () => {
    const text = 'a😀b é composer 😀COMPOSER end';
    const highlights: SearchHighlight[] = [
      { start: 0, end: 1 },
      { start: 5, end: 15 },
      { start: 16, end: 26 },
    ];
    const segments = highlightSegments(text, highlights);
    expect(segments.map((segment) => segment.text).join('')).toBe(text);
    expect(segments.filter((segment) => segment.match).map((segment) => segment.text)).toEqual([
      'a',
      'é composer',
      '😀COMPOSER',
    ]);
  });
});

describe('visibleSearchHits (archive filter + pinned ordering)', () => {
  const hits = [
    hit({ id: 'a', title: 'A (best)', score: 1_000_021, updated_at: NOW - 10 }),
    hit({ id: 'b', title: 'B archived', score: 1_000_011, updated_at: NOW - 20 }),
    hit({ id: 'c', title: 'C', score: 30, updated_at: NOW - 30 }),
    hit({ id: 'd', title: 'D pinned archived', score: 20, updated_at: NOW - 40 }),
  ];

  it('keeps the host relevance order and hides archived hits by default', () => {
    const visible = visibleSearchHits(hits, { archivedIds: ['b', 'd'], showArchived: false });
    expect(visible.map((entry) => entry.id)).toEqual(['a', 'c']);
  });

  it('includes archived hits when Show archived is on', () => {
    const visible = visibleSearchHits(hits, { archivedIds: ['b', 'd'], showArchived: true });
    expect(visible.map((entry) => entry.id)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('sorts pinned hits first, stably, after archived filtering', () => {
    const pinned = visibleSearchHits(hits, {
      archivedIds: ['b', 'd'],
      pinnedIds: ['c', 'b', 'a'],
      showArchived: false,
    });
    expect(pinned.map((entry) => entry.id)).toEqual(['a', 'c']);
    const withArchived = visibleSearchHits(hits, {
      archivedIds: ['b', 'd'],
      pinnedIds: ['c', 'd', 'b'],
      showArchived: true,
    });
    // Pinned membership is a stable partition over the incoming relevance
    // order: pinned hits keep their relative order (b, c, d), then unpinned (a).
    expect(withArchived.map((entry) => entry.id)).toEqual(['b', 'c', 'd', 'a']);
  });

  it('never mutates the input array or hit objects', () => {
    const input = [...hits];
    const visible = visibleSearchHits(input, {
      archivedIds: ['b'],
      pinnedIds: ['c'],
      showArchived: true,
    });
    expect(visible).not.toBe(input);
    expect(input.map((entry) => entry.id)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('counts archived hits for the Show archived (N) label', () => {
    expect(archivedSearchHitCount(hits, ['b', 'd'])).toBe(2);
    expect(archivedSearchHitCount(hits, ['b', 'not-a-hit'])).toBe(1);
    expect(archivedSearchHitCount(hits, [])).toBe(0);
    expect(archivedSearchHitCount([], ['a'])).toBe(0);
  });

  it('filters archived hits before pinned ordering so hidden archived pins never leak', () => {
    const onlyArchived = visibleSearchHits(hits, {
      archivedIds: ['a', 'b', 'c', 'd'],
      pinnedIds: ['d'],
      showArchived: false,
    });
    expect(onlyArchived).toEqual([]);
  });
});

describe('visibleSearchHits hidden filter (T31)', () => {
  const hits = [
    hit({ id: 'a', title: 'A (best)', score: 1_000_021, updated_at: NOW - 10 }),
    hit({ id: 'b', title: 'B hidden', score: 1_000_011, updated_at: NOW - 20 }),
    hit({ id: 'c', title: 'C', score: 30, updated_at: NOW - 30 }),
    hit({ id: 'd', title: 'D pinned hidden archived', score: 20, updated_at: NOW - 40 }),
  ];

  it('hides hidden hits by default without touching archived behavior', () => {
    const visible = visibleSearchHits(hits, {
      archivedIds: ['d'],
      hiddenIds: ['b', 'd'],
      showArchived: false,
      showHidden: false,
    });
    expect(visible.map((entry) => entry.id)).toEqual(['a', 'c']);
  });

  it('includes hidden hits only when Show hidden is on', () => {
    const hiddenOn = visibleSearchHits(hits, {
      archivedIds: ['d'],
      hiddenIds: ['b', 'd'],
      showArchived: false,
      showHidden: true,
    });
    expect(hiddenOn.map((entry) => entry.id)).toEqual(['a', 'b', 'c']);
    // Both toggles: everything visible, pinned first, stable.
    const both = visibleSearchHits(hits, {
      archivedIds: ['d'],
      hiddenIds: ['b', 'd'],
      pinnedIds: ['c', 'd'],
      showArchived: true,
      showHidden: true,
    });
    expect(both.map((entry) => entry.id)).toEqual(['c', 'd', 'a', 'b']);
    // Archived still filters the hidden-on set.
    const hiddenOnArchivedOff = visibleSearchHits(hits, {
      archivedIds: ['d'],
      hiddenIds: ['b', 'd'],
      showArchived: false,
      showHidden: true,
    });
    expect(hiddenOnArchivedOff.map((entry) => entry.id)).toEqual(['a', 'b', 'c']);
  });

  it('omitting hiddenIds/showHidden keeps the T20 call shape valid', () => {
    const visible = visibleSearchHits(hits, { archivedIds: ['d'], showArchived: false });
    expect(visible.map((entry) => entry.id)).toEqual(['a', 'b', 'c']);
    const all = visibleSearchHits(hits, { archivedIds: ['d'], showArchived: true });
    expect(all.map((entry) => entry.id)).toEqual(['a', 'b', 'c', 'd']);
  });

  it('never mutates inputs and counts hidden hits for Show hidden (N)', () => {
    const input = [...hits];
    visibleSearchHits(input, {
      archivedIds: ['d'],
      hiddenIds: ['b', 'd'],
      showArchived: true,
      showHidden: true,
    });
    expect(input.map((entry) => entry.id)).toEqual(['a', 'b', 'c', 'd']);
    expect(hiddenSearchHitCount(hits, ['b', 'd'])).toBe(2);
    expect(hiddenSearchHitCount(hits, ['b', 'not-a-hit'])).toBe(1);
    expect(hiddenSearchHitCount(hits, [])).toBe(0);
    expect(hiddenSearchHitCount([], ['a'])).toBe(0);
  });
});

describe('snippet and hit shapes compose with row helpers', () => {
  it('keeps source and highlight metadata intact for rendering', () => {
    const value = snippet({
      source: 'tool',
      text: 'read path src/composer.ts line 12',
      highlights: [{ start: 14, end: 22 }],
    });
    expect(sourceLabel(value.source)).toBe('tool');
    const segments = highlightSegments(value.text, value.highlights);
    expect(segments.filter((segment) => segment.match).map((segment) => segment.text)).toEqual([
      'composer',
    ]);
    expect(matchCountLabel(hit().match_count)).toBe('2 matches');
  });
});

describe('targeting a message from Search', () => {
  const first = snippet({ message_id: MESSAGE_ID });
  const second = snippet({ message_id: MESSAGE_ID_2 });
  const row = hit({ id: SESSION_ID, title_matches: 0, message_matches: 2, snippets: [first, second] });

  it('binds the chosen snippet to this chat, project, creation and literal query', () => {
    expect(searchTarget(row, '  Composer  ')).toEqual({
      workspace: row.workspace_path, createdAt: row.created_at, sessionId: row.id,
      query: 'Composer', messageId: MESSAGE_ID,
    });
    expect(searchTarget(row, 'Composer', 1)?.messageId).toBe(MESSAGE_ID_2);
    expect(searchTarget(row, 'Composer', 2)).toBeNull();
    expect(searchTarget(row, 'x')).toBeNull();
    expect(searchTarget(row, 'x'.repeat(SEARCH_QUERY_MAX_CHARS + 1))).toBeNull();
    for (const change of [
      { title_matches: 1 }, { parent_id: SESSION_ID_2 }, { message_matches: 0 }, { workspace_path: '../other' },
      { created_at: NaN }, { snippets: [snippet()] }, { snippets: [snippet({ message_id: 'invalid' })] },
      { snippets: [snippet({ source: 'tool', message_id: MESSAGE_ID })] },
      { snippets: [snippet({ source: 'title', message_id: MESSAGE_ID })] },
    ]) expect(searchTarget({ ...row, ...change }, 'composer')).toBeNull();
  });

  it('requires one current prompt or reply with that text, even if another message still matches', () => {
    const target = searchTarget(row, 'Composer')!;
    const user = userMessage(MESSAGE_ID, 'Use composer');
    const assistant = assistantMessage(MESSAGE_ID, [textPart('Use COMPOSER')]);
    const other = userMessage(MESSAGE_ID_2, 'Composer');
    expect(matchesSearchMessage(target, [user, other])).toBe(true);
    expect(matchesSearchMessage(target, [other, assistant])).toBe(true);
    for (const messages of [
      [other], [user, assistant], [user, user], [other, { ...user, session_id: SESSION_ID_2 }],
      [{ ...user, role: 'tool' as const }], [{ ...user, role: 'system' as const }],
      [other, userMessage(MESSAGE_ID, 'Updated request')],
      [other, assistantMessage(MESSAGE_ID, [{ type: 'reasoning', text: 'Composer' }])],
    ]) expect(matchesSearchMessage(target, messages)).toBe(false);
  });
});

describe('bounded session search filters', () => {
  const options = {
    archivedIds: [SESSION_ID_2], pinnedIds: [SESSION_ID], hiddenIds: [SESSION_ID_2],
    showArchived: false, showHidden: false,
  };
  const filters = {
    archived: [SESSION_ID_2], pinned: [SESSION_ID], hidden: [SESSION_ID_2], omitted: [] as string[],
    showArchived: false, showHidden: false,
  };

  it('normalizes stale local preference IDs without mutating or clipping valid filters', () => {
    const id = 'baadca11-1111-4111-8111-abcdefabcdef';
    const ids = Object.freeze(['old-chat', id.toUpperCase(), id, '00000000-0000-0000-0000-000000000000', SESSION_ID]);
    expect(searchPreferenceIds(ids)).toEqual([id, SESSION_ID]);
    expect(ids[1]).toBe(id.toUpperCase());
    const many = Array.from({ length: 501 }, (_, i) => 'aaaaaaaa-1111-4111-8111-' + String(i).padStart(12, '0'));
    const valid = searchPreferenceIds(['stale', ...many]);
    expect(valid).toEqual(many);
    expect(searchFilterKey({ ...options, hiddenIds: valid }, [], [])).toBeNull();
    expect(searchFilterKey(options, ['stale'], [])).toBeNull();
    expect(searchFilterKey(options, [], ['stale'])).toBeNull();
  });

  it('canonicalizes sets, deduplicates pending and idle IDs, and never truncates invalid filters', () => {
    const pending = [SESSION_ID_2, SESSION_ID];
    const key = searchFilterKey(options, pending, [SESSION_ID]);
    expect(JSON.parse(key!)).toEqual({ ...filters, omitted: [SESSION_ID, SESSION_ID_2] });
    expect(searchFilterKey(options, [SESSION_ID], pending)).toBe(key);
    expect(pending).toEqual([SESSION_ID_2, SESSION_ID]);
    for (const id of ['not-an-id', SESSION_ID + ' ', '00000000-0000-0000-0000-000000000000']) {
      expect(searchFilterKey(options, [id], [])).toBeNull();
    }
    const ids = Array.from({ length: 8193 }, (_, i) => 'aaaaaaaa-1111-4111-8111-' + String(i).padStart(12, '0'));
    expect(searchFilterKey({ ...options, archivedIds: ids.slice(0, 8192) }, [], [])).not.toBeNull();
    expect(searchFilterKey({ ...options, hiddenIds: ids.slice(0, 501) }, [], [])).toBeNull();
    expect(searchFilterKey({ ...options, pinnedIds: ids.slice(0, 501) }, [], [])).toBeNull();
    expect(searchFilterKey({ ...options, archivedIds: ids }, [], [])).toBeNull();
    expect(searchFilterKey(options, ids, [])).toBeNull();
  });

  it('checks modern pages for excluded rows, valid counts, stable identity and the response limit', () => {
    const visible = { ...hit({ id: SESSION_ID }), archived: false };
    const archived = { ...hit({ id: SESSION_ID_2 }), archived: true };
    const result = { hits: [visible], archived_count: 10, hidden_count: 5 };
    expect(checkedSearchPage(result, filters)).toEqual({
      hits: [visible], counts: { archived: 10, hidden: 5, archivedRows: [] },
    });
    expect(checkedSearchPage([visible], filters)).toEqual({ hits: [visible], counts: null });
    for (const bad of [
      { ...result, hidden_count: -1 }, { ...result, archived_count: 0.5 }, { ...result, hidden_count: 501 },
      { ...result, hits: [archived] }, { ...result, hits: [visible, visible] },
      { ...result, hits: [{ ...visible, parent_id: SESSION_ID_2 }] },
      { ...result, hits: [{ ...visible, id: '' }] },
      { ...result, hits: [{ ...archived, archived: false }] },
      { ...result, hits: Array.from({ length: 51 }, (_, i) => ({
        ...visible, id: 'bbbbbbbb-1111-4111-8111-' + String(i).padStart(12, '0'),
      })) },
    ]) expect(() => checkedSearchPage(bad, filters)).toThrow('search results changed');
    const all = { ...filters, showHidden: true, showArchived: true };
    expect(() => checkedSearchPage(result, { ...all, omitted: [SESSION_ID] })).toThrow();
    expect(() => checkedSearchPage({ ...result, hits: [archived], archived_count: 0 }, all)).toThrow();
    expect(() => checkedSearchPage({ ...result, hits: [archived], hidden_count: 0 }, all)).toThrow();
    expect(checkedSearchPage({ ...result, hits: [archived] }, all).counts?.archivedRows).toEqual([SESSION_ID_2]);
  });
});

describe('search hit identity', () => {
  const row = hit({ id: 'abcd0001-1111-4111-8111-1234567890ab' });
  const other = hit({ id: SESSION_ID, workspace_path: '/other' });
  const board = { workspacePath: row.workspace_path, sessions: [row], activeSession: row };
  const overview = {
    workspace_path: board.workspacePath, sessions: [row, other],
    projects: [row, other].map(({ workspace_path: path }) => ({ path, name: 'App', session_count: 1, updated_at: NOW })),
  };

  it('allows current and older remote rows, rejecting reused, duplicate and conflicting owners', () => {
    expect(searchOwnerMatches(row, board, overview)).toBe(true);
    expect(searchOwnerMatches(other, board, overview)).toBe(true);
    expect(searchOwnerMatches({ ...other, id: SESSION_ID_2 }, board, overview)).toBe(true);
    expect(searchOwnerMatches({ ...row, id: SESSION_ID_2 }, board, overview)).toBe(false);
    expect(searchOwnerMatches(other, board, { ...overview, workspace_path: '/moved' })).toBe(false);
    for (const value of [row, { ...row, id: row.id.toUpperCase() }]) {
      expect(searchOwnerMatches(row, board, { ...overview, sessions: [...overview.sessions, value] })).toBe(false);
      expect(searchOwnerMatches(row, { ...board, sessions: [row, value] }, overview)).toBe(false);
    }
    for (const patch of [
      { parent_id: SESSION_ID }, { workspace_path: '/other' }, { workspace_path: '/../other' },
      { created_at: NaN }, { created_at: NOW }, { id: 'malformed' }, { id: row.id.toUpperCase() },
    ]) expect(searchOwnerMatches({ ...row, ...patch }, board, overview)).toBe(false);
  });

  it('keeps note titles and real text snippets without offering a lookalike as an ID match', () => {
    const token = '@session:' + row.id;
    const named = hit({ title: 'See ' + token });
    const title = snippet({ source: 'title', text: token });
    const message = snippet({ text: 'Mentioned ' + token, message_id: MESSAGE_ID });
    const tool = snippet({ source: 'tool', text: 'Result of ' + token });
    for (const name of [token, token.toUpperCase(), token.repeat(2), ' \u200b(' + token + ')\u200e']) {
      const spoof = hit({ title: name, id: SESSION_ID, snippets: [title] });
      expect(mentionSearchHits([spoof, named], row.id)).toEqual([named]);
      expect(mentionSearchHits([spoof], null)).toEqual([spoof]);
      expect(mentionSearchHits([{ ...spoof, snippets: [title, snippet()] }], row.id)).toEqual([]);
      const found = mentionSearchHits([{ ...spoof, snippets: [title, message] }], row.id);
      expect(found).toEqual([{ ...spoof, title_matches: 0, match_count: 1, snippets: [message] }]);
      expect(searchTarget(found[0]!, token)?.messageId).toBe(MESSAGE_ID);
      const result = { ...spoof, message_matches: 0, tool_matches: 2, snippets: [title, tool] };
      expect(mentionSearchHits([result], row.id)).toEqual([{ ...result, title_matches: 0, snippets: [tool] }]);
    }
  });
});
