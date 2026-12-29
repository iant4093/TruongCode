import { validNativeTicket, type SessionDto, type WorkspaceFileContent } from '../contract';
import { previewKindByExtension } from './fileKind';
import { completeFileText, matchesFileLabel } from './filePathCopy';
import { FILE_TAB_LIMIT, validTabPath, type FileTabs } from './fileTabs';
import { normalizeSessionId } from './sessionMentions';
import { loadedSourceFingerprint } from './sourceComments';
import { visibleWorkspacePath } from './visiblePath';

export function verifiedFindOwner(chat: SessionDto | null, rows: readonly SessionDto[]) {
  if (!chat || chat.parent_id !== null || !Number.isSafeInteger(chat.created_at) || chat.created_at <= 0 ||
      normalizeSessionId(chat.id) !== chat.id || chat.id === '00000000-0000-0000-0000-000000000000') return false;
  const matches = rows.filter(row => normalizeSessionId(row.id) === chat.id);
  return matches.length === 1 && matches[0]?.id === chat.id && matches[0].parent_id === null &&
    matches[0].created_at === chat.created_at;
}

interface Entry {
  query: string;
  occurrence: number;
  modified: number;
  fingerprint: Promise<string>;
}

export type SourceFind = {
  restore: () => Promise<{ query: string; occurrence: number } | null>;
  remember: (query: string, occurrence: number) => void;
  forget: () => void;
};

/** Owned by a single open viewer, never by the persistent file tab list.
 * Retain at most 24 short queries, never the document, a native ticket, hits or a DOM range. */
export class FileFindMemory {
  private readonly entries = new Map<string, Entry>();

  constructor(private readonly workspace: string, private readonly root: string) {}

  clear() { this.entries.clear(); }
  forget(path: string) { this.entries.delete(path); }

  owns(tabs: FileTabs) {
    return !!this.root && tabs.workspace === this.workspace && tabs.root === this.root &&
      tabs.paths.length <= FILE_TAB_LIMIT && new Set(tabs.paths).size === tabs.paths.length;
  }

  retain(tabs: FileTabs) {
    if (!this.owns(tabs)) {
      this.clear();
      return;
    }
    for (const path of this.entries.keys()) if (!tabs.paths.includes(path)) this.forget(path);
  }

  /** This capability lives with the current, already-authorized source view.
   * A different tab must get its own fresh read and prove the complete text again. */
  source(file: WorkspaceFileContent, tabs: FileTabs, captureOnly = false): SourceFind | undefined {
    const { path, mtime_ms: modified } = file;
    if (!this.owns(tabs) || tabs.active !== path || !tabs.paths.includes(path) ||
        (!captureOnly && !validNativeTicket(file.copy_ticket)) || !Number.isSafeInteger(modified) || modified <= 0 ||
        !validTabPath(path) || !visibleWorkspacePath(this.workspace, path) || !matchesFileLabel(file) ||
        (file.extension !== null && typeof file.extension !== 'string')) return;
    const kind = previewKindByExtension({ name: file.name, binary: false, extension: null });
    if (kind !== previewKindByExtension(file) || !completeFileText(file, kind)) return;
    let digest: Promise<string> | undefined;
    const proof = () => digest ??= loadedSourceFingerprint(file).catch(() => '');
    const forget = () => this.forget(path);
    return {
      forget,
      remember: (query, occurrence) => {
        if (!query || query.length > 512 || /[\p{Cc}\p{Cs}]/u.test(query) ||
            !Number.isSafeInteger(occurrence) || occurrence < 0 || occurrence >= file.size ||
            (!this.entries.has(path) && this.entries.size >= FILE_TAB_LIMIT)) {
          forget();
          return;
        }
        this.entries.set(path, { query, occurrence, modified, fingerprint: proof() });
      },
      restore: async () => {
        const item = this.entries.get(path);
        if (!item || captureOnly) return null;
        const [previous, current] = await Promise.all([item.fingerprint, proof()]);
        // A newer query, dismissal or removal wins even if hashing finished late.
        if (this.entries.get(path) !== item) return null;
        if (modified !== item.modified || !/^[0-9a-f]{64}$/.test(current) || current !== previous) {
          forget();
          return null;
        }
        return { query: item.query, occurrence: item.occurrence };
      },
    };
  }
}
