// T44 — pure `@session:<uuid>` mention helpers: token validation, parser and
// tokenizer boundaries, chip labels, mention-session selection/search and the
// title index. Rendering through Marked/DOMPurify is covered in markdown.test.ts.
import { describe, expect, it } from 'vitest';
import type { HomeSession } from '../contract';
import {
  MAX_MENTION_SESSIONS,
  MAX_SESSION_ITEMS,
  MAX_SESSION_MENTIONS_PER_TEXT,
  SESSION_LINK_LABEL_MAX_CHARS,
  buildSessionLinkIndex,
  copyableSessionTitle,
  filterMentionSessions,
  isMentionableSessionId,
  matchSessionMentionAtStart,
  normalizeSessionId,
  parseSessionMention,
  selectMentionSessions,
  sessionLinkLabel,
  sessionLinkTitle,
  sessionMentionMeta,
  sessionMentionTarget,
  sessionMentionToken,
  sessionMentions,
  shortSessionId,
  tokenizeSessionMentions,
} from '../lib/sessionMentions';

const ID_A = '550e8400-e29b-41d4-a716-446655440000';
const ID_B = '6ba7b810-9dad-11d1-80b4-00c04fd430c8';
const ID_C = '9f1c2d3e-4a5b-4c6d-8e7f-0a1b2c3d4e5f';
const ID_D = '11111111-2222-4333-8444-555555555555';
const ID_E = '22222222-3333-4444-8555-666666666666';
const ID_F = '33333333-4444-4555-8666-777777777777';
const ID_UPPER = '550E8400-E29B-41D4-A716-446655440000';

const BASE_TIME = 1_700_000_000_000;

function session(overrides: Partial<HomeSession> = {}): HomeSession {
  return {
    id: ID_A,
    parent_id: null,
    title: 'Harden the AgentRunner stream',
    mode: 'build',
    model_id: 'anthropic/claude-sonnet-4-5',
    workspace_path: '/Users/ian/projects/TruongCode',
    created_at: BASE_TIME,
    updated_at: BASE_TIME + 100_000,
    ...overrides,
  };
}

const SESSIONS: HomeSession[] = [
  session({
    id: ID_A,
    title: 'Harden the AgentRunner stream',
    workspace_path: '/Users/ian/projects/TruongCode',
    updated_at: BASE_TIME + 100_000,
  }),
  session({
    id: ID_B,
    title: 'Design notes for the release',
    workspace_path: '/Users/ian/projects/notes',
    updated_at: BASE_TIME + 200_000,
  }),
  session({
    id: ID_C,
    title: 'Release checklist follow-up',
    workspace_path: '/Users/ian/projects/TruongCode',
    updated_at: BASE_TIME + 300_000,
  }),
];

const SEARCH_SESSIONS: HomeSession[] = [
  ...SESSIONS,
  session({
    id: ID_D,
    title: 'Other work',
    workspace_path: '/Users/ian/projects/release-lab',
    updated_at: BASE_TIME + 150_000,
  }),
];

describe('session mention ids and tokens', () => {
  it('normalizes canonical UUIDs and rejects anything else', () => {
    expect(normalizeSessionId(ID_A)).toBe(ID_A);
    expect(normalizeSessionId(`  ${ID_UPPER}  `)).toBe(ID_A);
    for (const bad of [
      '',
      '   ',
      'ses_0123456789abcdefghijklmnop',
      '550e8400-e29b-41d4-a716-44665544000', // 35 chars
      '550e8400-e29b-41d4-a716-4466554400000', // 37 chars
      '550e8400e29b41d4a716446655440000', // no hyphens
      '550e8400-e29b-41d4-a716-44665544zzzz', // non-hex
      `${ID_A}-extra`,
      'has space',
      'not-a-session',
    ]) {
      expect(normalizeSessionId(bad), bad).toBeNull();
    }
    expect(isMentionableSessionId(ID_A)).toBe(true);
    expect(isMentionableSessionId(ID_UPPER)).toBe(true);
    expect(isMentionableSessionId('ses_123')).toBe(false);
    expect(isMentionableSessionId('')).toBe(false);
  });

  it('serializes the stable @session:<uuid> token and applyMention target', () => {
    expect(sessionMentionToken(ID_A)).toBe(`@session:${ID_A}`);
    expect(sessionMentionToken(ID_UPPER)).toBe(`@session:${ID_A}`);
    expect(sessionMentionTarget(ID_A)).toBe(`session:${ID_A}`);
    expect(sessionMentionToken('nope')).toBeNull();
    expect(sessionMentionTarget('nope')).toBeNull();
  });

  it('parses only a complete trimmed token', () => {
    expect(parseSessionMention(`@session:${ID_A}`)).toBe(ID_A);
    expect(parseSessionMention(`  @session:${ID_UPPER}  `)).toBe(ID_A);
    expect(parseSessionMention(`see @session:${ID_A}`)).toBeNull();
    expect(parseSessionMention(`@session:${ID_A} extra`)).toBeNull();
    expect(parseSessionMention(`@session:${ID_A}-extra`)).toBeNull();
    expect(parseSessionMention('@session:ses_123')).toBeNull();
    expect(parseSessionMention('')).toBeNull();
    expect(parseSessionMention(ID_A)).toBeNull();
  });
});

describe('sessionMentions / tokenizeSessionMentions', () => {
  it('finds complete tokens with exact source spans and normalized ids', () => {
    const text = `See @session:${ID_A}, then @session:${ID_B}.`;
    const matches = sessionMentions(text);
    expect(matches).toHaveLength(2);
    expect(matches[0]).toEqual({
      id: ID_A,
      raw: `@session:${ID_A}`,
      start: 4,
      end: 4 + `@session:${ID_A}`.length,
    });
    expect(matches[1]!.id).toBe(ID_B);
    for (const match of matches) {
      expect(text.slice(match.start, match.end)).toBe(match.raw);
    }
  });

  it('accepts adjacent punctuation, emphasis and back-to-back punctuation-separated tokens', () => {
    const cases: Array<[string, string[]]> = [
      [`(@session:${ID_A})`, [ID_A]],
      [`"@session:${ID_B}"`, [ID_B]],
      [`**@session:${ID_C}**`, [ID_C]],
      [`@session:${ID_A},@session:${ID_B}`, [ID_A, ID_B]],
      [`@session:${ID_C}!`, [ID_C]],
      [`[docs](https://example.com) @session:${ID_A}.`, [ID_A]],
    ];
    for (const [sample, expected] of cases) {
      expect(sessionMentions(sample).map((m) => m.id), sample).toEqual(expected);
    }
    expect(sessionMentions(`@session:${ID_A},@session:${ID_B}`).map((m) => m.id)).toEqual([
      ID_A,
      ID_B,
    ]);
  });

  it('rejects malformed, embedded, email, URL and path-like tokens', () => {
    for (const bad of [
      `@session:${ID_A}extra`,
      `@session:${ID_A}-extra`,
      `@session:${ID_A}/path`,
      `@session:${ID_A}_x`,
      `@session:${ID_A}x`,
      `@session:${ID_A.slice(0, -1)}`,
      `@session:${ID_A}0`,
      `@session:${ID_A.slice(0, -4)}zzzz`,
      `foo@session:${ID_A}`,
      `@@session:${ID_A}`,
      `/@session:${ID_A}`,
      `x-@session:${ID_A}`,
      `https://host/@session:${ID_A}`,
      `@SESSION:${ID_A}`,
      `@other:${ID_A}`,
      `@session:ses_0123456789abcdefghijklmnop`,
    ]) {
      expect(sessionMentions(bad), bad).toEqual([]);
    }
    // Directly glued tokens: only the first is a complete, bounded mention; the
    // second is blocked by the word-character lookbehind.
    expect(sessionMentions(`@session:${ID_A}@session:${ID_B}`).map((m) => m.id)).toEqual([ID_A]);
    expect(sessionMentions('@session:')).toEqual([]);
    expect(sessionMentions('hello @ world')).toEqual([]);
  });

  it('normalizes uppercase hex but preserves the exact raw token', () => {
    const matches = sessionMentions(`@session:${ID_UPPER}`);
    expect(matches).toHaveLength(1);
    expect(matches[0]!.id).toBe(ID_A);
    expect(matches[0]!.raw).toBe(`@session:${ID_UPPER}`);
  });

  it('tokenizes text and sessions into lossless segments', () => {
    const text = `before @session:${ID_A} middle @session:${ID_B}, after`;
    const segments = tokenizeSessionMentions(text);
    expect(segments).toEqual([
      { kind: 'text', text: 'before ' },
      { kind: 'session', id: ID_A, raw: `@session:${ID_A}` },
      { kind: 'text', text: ' middle ' },
      { kind: 'session', id: ID_B, raw: `@session:${ID_B}` },
      { kind: 'text', text: ', after' },
    ]);
    const joined = segments
      .map((segment) => (segment.kind === 'text' ? segment.text : segment.raw))
      .join('');
    expect(joined).toBe(text);
    // No mention at all → one literal segment.
    expect(tokenizeSessionMentions('plain text')).toEqual([{ kind: 'text', text: 'plain text' }]);
    expect(tokenizeSessionMentions('')).toEqual([]);
    // A mention at the very start/end needs no empty text segments.
    expect(tokenizeSessionMentions(`@session:${ID_A}`)).toEqual([
      { kind: 'session', id: ID_A, raw: `@session:${ID_A}` },
    ]);
  });

  it('caps matches: excess tokens stay raw text and never render as chips', () => {
    const total = MAX_SESSION_MENTIONS_PER_TEXT + 5;
    const text = Array.from({ length: total }, (_, index) => `@session:${ID_A} #${index}`).join(' ');
    const matches = sessionMentions(text);
    expect(matches).toHaveLength(MAX_SESSION_MENTIONS_PER_TEXT);
    expect(sessionMentions(text, 3)).toHaveLength(3);
    expect(sessionMentions(text, 0)).toEqual([]);
    expect(sessionMentions(text, 999)).toHaveLength(MAX_SESSION_MENTIONS_PER_TEXT);

    const segments = tokenizeSessionMentions(text, 2);
    expect(segments.filter((segment) => segment.kind === 'session')).toHaveLength(2);
    expect(segments[segments.length - 1]!.kind).toBe('text');
    const tail = segments[segments.length - 1]!;
    if (tail.kind === 'text') {
      expect(tail.text).toContain(`@session:${ID_A}`);
      expect(tail.text).toContain(`#${total - 1}`);
    }
    const joined = segments
      .map((segment) => (segment.kind === 'text' ? segment.text : segment.raw))
      .join('');
    expect(joined).toBe(text);
    // Zero/empty inputs.
    expect(tokenizeSessionMentions(text, 0)).toEqual([{ kind: 'text', text }]);
  });

  it('keeps unsafe HTML as literal text data (never markup)', () => {
    const unsafe = `<img src=x onerror=alert(1)> @session:${ID_A} <script>alert(2)</script>`;
    const segments = tokenizeSessionMentions(unsafe);
    expect(segments[0]).toEqual({
      kind: 'text',
      text: '<img src=x onerror=alert(1)> ',
    });
    expect(segments[1]).toEqual({ kind: 'session', id: ID_A, raw: `@session:${ID_A}` });
    expect(segments[2]).toEqual({
      kind: 'text',
      text: ' <script>alert(2)</script>',
    });
    // Nothing is turned into session segments from the HTML payload.
    const onlyHtml = tokenizeSessionMentions('<img src=x onerror=alert(1)>');
    expect(onlyHtml).toEqual([{ kind: 'text', text: '<img src=x onerror=alert(1)>' }]);
  });

  it('matchSessionMentionAtStart mirrors the global boundary rules', () => {
    expect(matchSessionMentionAtStart(`@session:${ID_A} tail`)).toEqual({
      id: ID_A,
      raw: `@session:${ID_A}`,
    });
    expect(matchSessionMentionAtStart(`@session:${ID_A}`)).not.toBeNull();
    // Context character passed by the Markdown lexer.
    expect(matchSessionMentionAtStart(`@session:${ID_A}`, 'o')).toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}`, '@')).toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}`, '/')).toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}`, '-')).toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}`, ':')).toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}`, ' ')).not.toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}`, '(')).not.toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}-extra`)).toBeNull();
    expect(matchSessionMentionAtStart(`@session:${ID_A}/x`)).toBeNull();
  });
});

describe('session chip labels and title index', () => {
  it('copies a full trusted title with interior spacing and refuses invisible or multiline values', () => {
    const long = '🔎'.repeat(120);
    expect(copyableSessionTitle(long)).toBe(long);
    expect(copyableSessionTitle('  Work  session — 前端 ')).toBe('Work  session — 前端');
    for (const value of [undefined, null, {}, ' ', 'a\nb', '\u2068test', 'a\u2028b', '\uD800', long + '!']) {
      expect(copyableSessionTitle(value)).toBeNull();
    }
  });

  it('short id and fallback labels', () => {
    expect(shortSessionId(ID_A)).toBe('550e8400');
    expect(shortSessionId(ID_UPPER)).toBe('550e8400');
    expect(shortSessionId('not-a-uuid')).toBe('not-a-uu');
    expect(sessionLinkLabel(ID_A)).toBe('Session 550e8400');
    expect(sessionLinkLabel(ID_A, null)).toBe('Session 550e8400');
    expect(sessionLinkLabel(ID_A, '   ')).toBe('Session 550e8400');
    expect(sessionLinkLabel(ID_A, '  Fix   login  ')).toBe('Fix login');
    expect(sessionLinkLabel(ID_A, 'Untitled')).toBe('Untitled');
  });

  it('bounds long titles and keeps the label readable', () => {
    const long = 'A'.repeat(SESSION_LINK_LABEL_MAX_CHARS + 30);
    const label = sessionLinkLabel(ID_A, long);
    expect(label.length).toBe(SESSION_LINK_LABEL_MAX_CHARS);
    expect(label.endsWith('…')).toBe(true);
    expect(sessionLinkLabel(ID_A, 'Fix\nlogin\tnow')).toBe('Fix login now');
    expect(sessionLinkLabel(ID_A, 'A\u202eB')).toBe(sessionLinkLabel(ID_A));
    expect(sessionLinkLabel(ID_A, 'A\u0007B')).toBe(sessionLinkLabel(ID_A));
    expect(sessionLinkLabel(ID_A, '🔎'.repeat(70))).toBe('🔎'.repeat(29) + '…');
  });

  it('tooltips include the target project when known and stay plain text', () => {
    expect(
      sessionLinkTitle(ID_A, { title: 'Fix login', workspacePath: '/Users/ian/My App' }),
    ).toBe('Open session: Fix login · My App');
    expect(sessionLinkTitle(ID_A, { title: 'Fix login', workspacePath: null })).toBe(
      'Open session: Fix login',
    );
    expect(sessionLinkTitle(ID_A)).toBe('Open session: Session 550e8400');
    expect(sessionLinkTitle(ID_A, { title: '<script>', workspacePath: '/tmp/x' })).toBe(
      'Open session: <script> · x',
    );
  });

  it('row meta combines project basename and relative time', () => {
    const row = session({ updated_at: BASE_TIME });
    expect(sessionMentionMeta(row, BASE_TIME + 5 * 60_000)).toBe('TruongCode · 5m ago');
    expect(sessionMentionMeta(row, BASE_TIME + 30_000)).toBe('TruongCode · just now');
    expect(
      sessionMentionMeta(session({ workspace_path: '/Users/ian/projects/notes', updated_at: BASE_TIME }), BASE_TIME + 3 * 3_600_000),
    ).toBe('notes · 3h ago');
  });

  it('builds an id → title/workspace index with first-wins, normalized keys and invalid ids skipped', () => {
    const index = buildSessionLinkIndex([
      { id: ID_UPPER, title: 'Overview title', workspace_path: '/a/TruongCode' },
      { id: ID_A, title: 'Board duplicate' },
      { id: ID_B, title: '', workspace_path: '' },
      { id: 'not-a-uuid', title: 'Bad' },
    ]);
    expect(index.size).toBe(2);
    expect(index.get(ID_A)).toEqual({
      id: ID_A,
      title: 'Overview title',
      workspacePath: '/a/TruongCode',
    });
    expect(index.get(ID_B)).toEqual({ id: ID_B, title: '', workspacePath: null });
    expect(index.get('not-a-uuid')).toBeUndefined();
    expect(buildSessionLinkIndex([]).size).toBe(0);
  });
});

describe('selectMentionSessions', () => {
  const child = session({ id: ID_D, parent_id: ID_A, title: 'Subagent child', updated_at: BASE_TIME + 500_000 });
  const invalid = session({ id: 'not-a-uuid', title: 'Bad id', updated_at: BASE_TIME + 600_000 });
  const all: HomeSession[] = [
    session({ id: ID_A, title: 'Pending delete', updated_at: BASE_TIME + 100_000 }),
    session({ id: ID_B, title: 'Archived', updated_at: BASE_TIME + 300_000 }),
    session({ id: ID_C, title: 'Hidden', updated_at: BASE_TIME + 200_000 }),
    session({ id: ID_D, title: 'Active thread', updated_at: BASE_TIME + 400_000 }),
    child,
    invalid,
    session({
      id: ID_E,
      title: 'Epsilon',
      workspace_path: '/x/other-project',
      updated_at: BASE_TIME + 350_000,
    }),
    session({ id: ID_F, title: 'Zeta', updated_at: BASE_TIME + 250_000 }),
  ];

  it('offers recent top-level sessions across projects and hides overlay/active/invalid rows', () => {
    const state = { archived: [ID_B], hidden: [ID_C] };
    const selected = selectMentionSessions(all, state, {
      pendingDeletedIds: [ID_A],
      activeSessionId: ID_D,
    });
    expect(selected.map((row) => row.id)).toEqual([ID_E, ID_F]);
    // Cross-project rows keep their workspace path for the row meta.
    expect(selected[0]!.workspace_path).toBe('/x/other-project');

    // With no active thread the active row is offered again; pending deletes stay hidden.
    const withoutActive = selectMentionSessions(all, state, { pendingDeletedIds: [ID_A] });
    expect(withoutActive.map((row) => row.id)).toEqual([ID_D, ID_E, ID_F]);
    // No overlays and no active id: every top-level, valid-id session is offered newest-first.
    expect(selectMentionSessions(all, { archived: [], hidden: [] }).map((row) => row.id)).toEqual([
      ID_D,
      ID_E,
      ID_B,
      ID_F,
      ID_C,
      ID_A,
    ]);
    expect(selectMentionSessions([], { archived: [], hidden: [] })).toEqual([]);
  });

  it('caps the picker input at MAX_MENTION_SESSIONS', () => {
    const many: HomeSession[] = Array.from({ length: MAX_MENTION_SESSIONS + 7 }, (_, index) =>
      session({
        id: `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`,
        updated_at: BASE_TIME + index * 1_000,
      }),
    );
    const selected = selectMentionSessions(many, { archived: [], hidden: [] });
    expect(selected).toHaveLength(MAX_MENTION_SESSIONS);
    expect(selected[0]!.updated_at).toBe(many[many.length - 1]!.updated_at);
  });
});

describe('filterMentionSessions', () => {
  it('keeps newest-first host order for an empty query and caps at the limit', () => {
    expect(filterMentionSessions(SESSIONS, '').map((row) => row.id)).toEqual([ID_C, ID_B, ID_A]);
    expect(filterMentionSessions(SESSIONS, '   ').map((row) => row.id)).toEqual([ID_C, ID_B, ID_A]);
    expect(filterMentionSessions(SESSIONS, '', 2).map((row) => row.id)).toEqual([ID_C, ID_B]);
    expect(filterMentionSessions(SESSIONS, '', 0)).toEqual([]);
    expect(filterMentionSessions(SESSIONS, '').length).toBeLessThanOrEqual(MAX_SESSION_ITEMS);
  });

  it('matches title, project basename, full id, short id and session: token queries', () => {
    expect(filterMentionSessions(SESSIONS, 'notes').map((row) => row.id)).toEqual([ID_B]);
    expect(filterMentionSessions(SESSIONS, 'AGENTRUNNER').map((row) => row.id)).toEqual([ID_A]);
    expect(filterMentionSessions(SEARCH_SESSIONS, 'truongcode').map((row) => row.id)).toEqual([
      ID_C,
      ID_A,
    ]);
    expect(filterMentionSessions(SESSIONS, ID_B).map((row) => row.id)).toEqual([ID_B]);
    expect(filterMentionSessions(SESSIONS, '6ba7b810').map((row) => row.id)).toEqual([ID_B]);
    expect(filterMentionSessions(SESSIONS, 'session:9f1c').map((row) => row.id)).toEqual([ID_C]);
    expect(filterMentionSessions(SESSIONS, '@session:9f1c').map((row) => row.id)).toEqual([ID_C]);
    // `@session:` with no id yet lists every session newest-first.
    expect(filterMentionSessions(SESSIONS, 'session:').map((row) => row.id)).toEqual([
      ID_C,
      ID_B,
      ID_A,
    ]);
    expect(filterMentionSessions(SESSIONS, 'zzzz')).toEqual([]);
    expect(filterMentionSessions(SESSIONS, 'zzzz', 0)).toEqual([]);
  });

  it('ranks title matches ahead of project matches and project matches ahead of title substrings', () => {
    const ranked = filterMentionSessions(SEARCH_SESSIONS, 'release').map((row) => row.id);
    // C: title prefix ("Release checklist…"); D: project prefix ("release-lab");
    // B: title substring ("…for the release").
    expect(ranked).toEqual([ID_C, ID_D, ID_B]);
    // The cap applies after ranking.
    expect(filterMentionSessions(SEARCH_SESSIONS, 'release', 2).map((row) => row.id)).toEqual([
      ID_C,
      ID_D,
    ]);
  });

  it('supports fuzzy subsequence matches and never offers children or invalid ids', () => {
    expect(filterMentionSessions(SESSIONS, 'hds').map((row) => row.id)).toContain(ID_A);
    expect(
      filterMentionSessions(
        [
          ...SESSIONS,
          session({ id: ID_D, parent_id: ID_A, title: 'Child release notes' }),
          session({ id: 'not-a-uuid', title: 'Release notes' }),
        ],
        'release',
      ).map((row) => row.id),
    ).toEqual([ID_C, ID_B]);
  });
});
