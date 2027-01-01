import { validNativeTicket, type SessionDto, type WorkspaceFileContent } from '../contract';
import { previewKindByExtension } from './fileKind';
import { completeFileText, matchesFileLabel } from './filePathCopy';
import { FILE_TAB_LIMIT, validTabPath, type FileTabs } from './fileTabs';
import { normalizeSessionId } from './sessionMentions';
import { loadedSourceFingerprint } from './sourceComments';
import type { SourceLayout } from './sourceViewport';
import { visibleWorkspacePath } from './visiblePath';

export function verifiedFindOwner(chat: SessionDto | null, rows: readonly SessionDto[]) {
  if (!chat || chat.parent_id !== null || !Number.isSafeInteger(chat.created_at) || chat.created_at <= 0 ||
      normalizeSessionId(chat.id) !== chat.id || chat.id === '00000000-0000-0000-0000-000000000000') return false;
  const matches = rows.filter(row => normalizeSessionId(row.id) === chat.id);
  return matches.length === 1 && matches[0]?.id === chat.id && matches[0].parent_id === null &&
    matches[0].created_at === chat.created_at;
}

interface Entry<T> {
  value: T;
  modified: number;
  fingerprint: Promise<string>;
}

interface Query { query: string; occurrence: number }
export interface LinkedLines { line: number; endLine?: number; column?: number; layout?: SourceLayout }

export type SourceFind = {
  restore: () => Promise<Query | null>;
  remember: (query: string, occurrence: number) => void;
  forget: () => void;
  reference: {
    restore: () => Promise<LinkedLines | null>;
    remember: (line: number, endLine?: number, column?: number) => void;
    capture?: (measure: (line: number) => SourceLayout | undefined) => void;
    forget: () => void;
  };
};

/** Owned by a single open viewer, never by the persistent file tab list.
 * A short query and a link's position expire independently. Neither
 * retains the document, a native ticket, hits, selections or a DOM range. */
export class FileFindMemory {
  private readonly searches = new Map<string, Entry<Query>>();
  private readonly references = new Map<string, Entry<LinkedLines>>();
  private readonly verified = new WeakMap<WorkspaceFileContent, Entry<LinkedLines>>();
  private readonly definitionTargets = new WeakSet<WorkspaceFileContent>();

  // A definition result is a one-time reveal even if a host provides
  // a copy ticket. A later visit to the same path owns a different read.
  markDefinitionTarget(file: WorkspaceFileContent) {
    this.definitionTargets.add(file);
  }

  constructor(private readonly workspace: string, private readonly root: string) {}

  clear() {
    this.searches.clear();
    this.references.clear();
  }

  forget(path: string) {
    this.searches.delete(path);
    this.references.delete(path);
  }

  owns(tabs: FileTabs) {
    return !!this.root && tabs.workspace === this.workspace && tabs.root === this.root &&
      tabs.paths.length <= FILE_TAB_LIMIT && new Set(tabs.paths).size === tabs.paths.length;
  }

  /** A confirmed symbol jump can return to the exact read that owned the
   * origin line. Never carry Find, a pending read or earlier destinations. */
  followDefinition(file: WorkspaceFileContent, tabs: FileTabs) {
    const origin = this.references.get(file.path);
    this.clear();
    if (origin && this.verified.get(file) === origin && this.owns(tabs) &&
        tabs.active && tabs.active !== file.path && tabs.paths.includes(tabs.active) && tabs.paths.includes(file.path)) {
      // Keep the same entry until unmount measures the departing viewport.
      this.references.set(file.path, origin);
    }
  }

  retain(tabs: FileTabs) {
    if (!this.owns(tabs)) {
      this.clear();
      return;
    }
    for (const entries of [this.searches, this.references]) {
      for (const path of entries.keys()) if (!tabs.paths.includes(path)) entries.delete(path);
    }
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
    const slot = <T>(entries: Map<string, Entry<T>>) => {
      const forget = () => { entries.delete(path); };
      return {
        forget,
        remember: (value: T) => {
          if (entries.has(path) || entries.size < FILE_TAB_LIMIT) {
            entries.set(path, { value, modified, fingerprint: proof() });
          }
        },
        restore: async () => {
          const item = entries.get(path);
          if (!item || captureOnly) return null;
          const [previous, current] = await Promise.all([item.fingerprint, proof()]);
          // A newer query, selection, dismissal or removal wins even if hashing finished late.
          if (entries.get(path) !== item) return null;
          if (modified !== item.modified || !/^[0-9a-f]{64}$/.test(current) || current !== previous) {
            forget();
            return null;
          }
          return { ...item.value };
        },
      };
    };
    const search = slot(this.searches);
    const reference = slot(this.references);
    let owned: Entry<LinkedLines> | undefined;
    return {
      ...search,
      remember: (query, occurrence) => {
        if (!query || query.length > 512 || /[\p{Cc}\p{Cs}]/u.test(query) ||
            !Number.isSafeInteger(occurrence) || occurrence < 0 || occurrence >= file.size) {
          search.forget();
          return;
        }
        search.remember({ query, occurrence });
      },
      reference: {
        forget: reference.forget,
        restore: async () => {
          const entry = this.references.get(path);
          if (!entry || captureOnly) return null;
          // A newer visit supersedes older pending reads before hashing.
          // Only the verified visit may record a departure measurement.
          const visit = { ...entry };
          this.references.set(path, visit);
          const saved = await reference.restore();
          if (!saved || this.references.get(path) !== visit) return null;
          owned = visit;
          this.verified.set(file, visit);
          return saved.layout ? { ...saved, layout: { ...saved.layout } } : saved;
        },
        capture: measure => {
          if (!owned || this.references.get(path) !== owned) return;
          const { line, endLine, column } = owned.value;
          const layout = measure(line);
          owned.value = { line, endLine, column };
          if (!layout) return;
          const { width, height, scale, wrap } = layout;
          if ([width, height, scale].every(v => Number.isFinite(v) && v > 0) && typeof wrap === 'boolean') {
            owned.value.layout = { width, height, scale, wrap };
          }
        },
        remember: (line, endLine, column) => {
          if (!Number.isSafeInteger(line) || line < 1 || line > file.size ||
              (column !== undefined && (this.definitionTargets.has(file) || endLine !== undefined ||
                !Number.isSafeInteger(column) || column < 1 || column > file.size)) ||
              (endLine !== undefined && (!Number.isSafeInteger(endLine) || endLine < line || endLine > 0xffff_ffff))) {
            reference.forget();
            return;
          }
          reference.remember({ line, endLine, column });
          owned = this.references.get(path);
          if (owned) this.verified.set(file, owned);
        },
      },
    };
  }
}
