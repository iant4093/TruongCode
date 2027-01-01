import { historyKey } from './historyNamespace';
import { closedWorkspaceId } from './closedTabHistory';
import { PREFS_STORAGE_KEY } from './preferences';
import { normalizeSessionId } from './sessionMentions';
import { readSessionState } from './sessionState';

export const TRANSCRIPT_PLACES_KEY = historyKey('truongcode.ui.readingPositions.v1');
const LIMIT = 64;
const MAX_LENGTH = 32_768;

export interface ReadingPosition {
  turnId: string;
  started: number;
  request: boolean;
  area: 'request' | 'response' | 'turn';
  probe: number;
  offset: number;
  height: number;
}

type Owner = { workspace: string; session: string; created: number };
type Entry = ReadingPosition & Owner;
type Book = { revision: number; rows: Entry[] };
export type ReadingVisit = { owner: Owner; raw: string | null; row?: Entry };

function uuid(id: string) {
  return typeof id === 'string' && normalizeSessionId(id) === id && id !== '00000000-0000-0000-0000-000000000000';
}

function valid(row: Entry) {
  return !!row && Object.keys(row).length === 10 &&
    typeof row.workspace === 'string' && /^[a-f0-9]{64}$/.test(row.workspace) &&
    uuid(row.session) && Number.isSafeInteger(row.created) && row.created > 0 &&
    typeof row.turnId === 'string' && row.turnId.startsWith('turn-') && uuid(row.turnId.slice(5)) &&
    Number.isSafeInteger(row.started) && row.started >= 0 && typeof row.request === 'boolean' &&
    (row.area === 'turn' || row.area === 'request' || row.area === 'response') &&
    Number.isFinite(row.probe) && row.probe >= 0 && row.probe <= 24 &&
    Number.isFinite(row.height) && row.height > 0 && row.height <= 67_108_864 &&
    Number.isFinite(row.offset) && row.offset >= -row.height && row.offset <= 4096;
}

function decode(raw: string | null): Book | null {
  if (raw === null) return { revision: 0, rows: [] };
  if (raw.length > MAX_LENGTH) return null;
  const book: Book = JSON.parse(raw);
  if (!book || Object.keys(book).length !== 2 || !Number.isSafeInteger(book.revision) || book.revision < 1 ||
      !Array.isArray(book.rows) || book.rows.length > LIMIT || !book.rows.every(valid)) return null;
  const keys = book.rows.map(row => row.workspace + row.session);
  return new Set(keys).size === keys.length ? book : null;
}

function enabled() {
  const raw = window.localStorage.getItem(PREFS_STORAGE_KEY);
  return raw !== null && JSON.parse(raw)?.rememberTranscriptPosition === true;
}

function visible(session: string) {
  const state = readSessionState();
  const matches = (id: string) => normalizeSessionId(id) === session;
  return !!state && !state.hidden.some(matches) && !state.archived.some(matches);
}

function sameChat(a: Owner, b: Owner) {
  return a.workspace === b.workspace && a.session === b.session;
}

/** No durable path, title, message, rendered node or reader preference is
 * copied into an entry. The workspace digest is ready before first paint. */
export class TranscriptPlaceStore {
  private readonly digests = new Map<string, string>();
  // undefined before an owner is checked, null for a blocked/corrupt visit.
  private active?: { owner: Owner; raw: string | null; saved: boolean } | null;

  async prepare(path: string) {
    if (!path || path.length > 8192 || this.digests.has(path)) return;
    const id = await closedWorkspaceId(path);
    if (!id) return;
    this.digests.set(path, id);
    if (this.digests.size > LIMIT) this.digests.delete(this.digests.keys().next().value!);
  }

  get recording() { return !!this.active; }
  get checked() { return this.active !== undefined; }
  get empty() { return this.active?.saved === false; }
  close() { this.active = undefined; }

  // Inspect once on the way into a chat. An unavailable book is different
  // from a valid book without a position for this chat.
  inspect(path: string, session: string, created: number): ReadingVisit | null {
    const workspace = this.digests.get(path);
    if (!workspace || !uuid(session) || !Number.isSafeInteger(created) || created <= 0) return null;
    try {
      if (!enabled() || !visible(session)) return null;
      const raw = window.localStorage.getItem(TRANSCRIPT_PLACES_KEY);
      const book = decode(raw);
      if (!book) return null;
      const owner = { workspace, session, created };
      const row = book.rows.find(item => sameChat(item, owner));
      return row && row.created > created ? null : { owner, raw, row };
    } catch { return null; }
  }

  open(path: string, session: string, created: number,
    visit = this.inspect(path, session, created)): ReadingPosition | undefined {
    this.close();
    if (!visit) {
      // Only a missing workspace digest needs the later attach() pass.
      if (this.digests.has(path)) this.active = null;
      return;
    }
    if (visit.owner.workspace !== this.digests.get(path) ||
        visit.owner.session !== session || visit.owner.created !== created) return;
    const { owner, raw, row } = visit;
    this.active = { owner, raw, saved: !!row };
    if (row?.created === created) return row;
  }

  // Compare the actual stored revision again before writing. An older
  // window must not undo a more recent scroll, deletion or opt-out.
  private commit(raw: string | null, revision: number, rows: Entry[]) {
    if (!Number.isSafeInteger(revision + 1)) return;
    const next = JSON.stringify({ revision: revision + 1, rows: rows.slice(-LIMIT) });
    if (next.length > MAX_LENGTH || !enabled() || window.localStorage.getItem(TRANSCRIPT_PLACES_KEY) !== raw) return;
    window.localStorage.setItem(TRANSCRIPT_PLACES_KEY, next);
    if (this.active?.raw === raw) {
      const { owner } = this.active;
      this.active.raw = next;
      this.active.saved = rows.some(row => sameChat(row, owner));
    }
  }

  save(position: ReadingPosition | null) {
    const active = this.active;
    if (!active || (!position && !active.saved)) return;
    try {
      const { owner, raw } = active;
      const book = decode(raw);
      if (!book || !visible(owner.session)) return;
      const others = book.rows.filter(row => !sameChat(row, owner));
      if (position) {
        const { turnId, started, request, area, probe, offset, height } = position;
        const row = { ...owner, turnId, started, request, area, probe, offset, height };
        if (!valid(row)) return;
        const previous = book.rows.find(item => sameChat(item, owner));
        if (previous && JSON.stringify(previous) === JSON.stringify(row)) return;
        others.push(row);
      }
      this.commit(raw, book.revision, others);
    } catch { /* A failed write must never interrupt scrolling. */ }
  }

  forget(path: string, sessions: ReadonlySet<string>) {
    const workspace = this.digests.get(path);
    if (!workspace || !sessions.size) return;
    try {
      const raw = window.localStorage.getItem(TRANSCRIPT_PLACES_KEY);
      const book = decode(raw);
      if (!book) return;
      const kept = book.rows.filter(row => row.workspace !== workspace || !sessions.has(row.session));
      if (kept.length !== book.rows.length) this.commit(raw, book.revision, kept);
    } catch { /* Best effort, even during deletion. */ }
  }

  disable(): boolean {
    this.close();
    this.digests.clear();
    try {
      if (!enabled()) window.localStorage.removeItem(TRANSCRIPT_PLACES_KEY);
      return true;
    } catch { return false; }
  }
}
