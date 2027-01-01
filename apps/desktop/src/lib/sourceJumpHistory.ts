import type { WorkspaceFileContent } from '../contract';
import { previewKindByExtension } from './fileKind';
import { completeFileText, matchesFileLabel } from './filePathCopy';
import { FILE_TAB_LIMIT, validTabPath, type FileTabs } from './fileTabs';
import { splitFileLines } from './files';
import { loadedSourceFingerprint } from './sourceComments';
import { visibleWorkspacePath } from './visiblePath';

export type SourcePoint = { line: number; column?: number; endLine?: number };
type Revision = {
  workspace: string; path: string; diagnostic: boolean;
  modified: number; size: number; fingerprint: string;
};
export type SourceLocation = Readonly<Revision & SourcePoint>;
export type SourceLocator = (point: SourcePoint) => SourceLocation | null;
export type SourceStep = Readonly<{ from: SourceLocation; to: SourceLocation; direction: -1 | 1 }>;

function locator(revision: Revision, content: string): SourceLocator {
  let rows: string[] | undefined;
  return ({ line, column, endLine }) => {
    rows ??= splitFileLines(content);
    if (!Number.isSafeInteger(line) || line < 1 || line > rows.length ||
        (endLine !== undefined && (!Number.isSafeInteger(endLine) || endLine < line || endLine > rows.length))) return null;
    const text = rows[line - 1];
    if (column !== undefined && (!Number.isSafeInteger(column) || column < 1 ||
        column > text.length || /[\uDC00-\uDFFF]/.test(text.charAt(column - 1)))) return null;
    return Object.freeze({ ...revision, line, column, endLine: endLine === line ? undefined : endLine });
  };
}

/** Only the mounted reader needs the text to validate a destination. History
 * receives plain coordinates and a digest, never the locator or the file. */
export async function sourceLocator(
  workspace: string, file: WorkspaceFileContent, diagnostic: boolean,
): Promise<SourceLocator | null> {
  const { path, size, mtime_ms: modified } = file;
  if (!Number.isSafeInteger(modified) || modified <= 0 || !validTabPath(path) ||
      !visibleWorkspacePath(workspace, path) || !matchesFileLabel(file) ||
      (file.extension !== null && typeof file.extension !== 'string')) return null;
  const kind = previewKindByExtension({ name: file.name, extension: null, binary: false });
  if (kind !== previewKindByExtension(file)) return null;
  const content = completeFileText(file, kind);
  if (!content) return null;
  const fingerprint = await loadedSourceFingerprint(file).catch(() => '');
  if (!/^[a-f0-9]{64}$/.test(fingerprint) || file.path !== path || file.size !== size ||
      file.mtime_ms !== modified || file.content !== content) return null;
  return locator({ workspace, path, diagnostic, modified, size, fingerprint }, content);
}

function sameRevision(left: Revision, right: Revision) {
  return left.path === right.path && left.workspace === right.workspace && left.modified === right.modified &&
    left.size === right.size && left.fingerprint === right.fingerprint;
}

function matches(left: SourceLocation, right: SourceLocation | null) {
  return !!right && sameRevision(left, right) && left.diagnostic === right.diagnostic &&
    left.line === right.line && (left.column ?? 1) === (right.column ?? 1) && left.endLine === right.endLine;
}

/** One live viewer, independent of the chat navigation stack and persistent
 * file tabs. A read never advances the cursor until the exact target matches. */
export class SourceJumpHistory {
  private entries: SourceLocation[] = [];
  private index = -1;
  private pending?: { files: FileTabs; step: SourceStep };

  constructor(private readonly workspace: string, private readonly root: string) {}

  get current(): SourceLocation | undefined { return this.entries[this.index]; }

  private owns(files: FileTabs) {
    return !!this.root && files.root === this.root && files.workspace === this.workspace &&
      !!files.active && files.paths.includes(files.active) && files.paths.length <= FILE_TAB_LIMIT &&
      new Set(files.paths).size === files.paths.length;
  }

  clear() {
    this.entries = [];
    this.index = -1;
    this.pending = undefined;
  }

  retain(files: FileTabs) {
    const current = this.current;
    if (!this.owns(files) || !current || !files.paths.includes(current.path)) return this.clear();
    if (this.pending?.files !== files) this.pending = undefined;
    const kept: SourceLocation[] = [];
    for (const entry of this.entries) {
      if (!files.paths.includes(entry.path)) continue;
      // Closing a tab between two visits can make the same point adjacent.
      if (!kept.length || !matches(kept[kept.length - 1], entry)) kept.push(entry);
      if (entry === current) this.index = kept.length - 1;
    }
    this.entries = kept;
  }

  record(files: FileTabs, read: SourceLocator, position: SourcePoint) {
    const point = read(position);
    if (!point || !this.owns(files) || files.active !== point.path || point.workspace !== this.workspace) return false;
    this.pending = undefined;
    if (this.current && matches(this.current, point)) {
      this.retain(files);
      return false;
    }
    const { workspace, path, diagnostic, modified, size, fingerprint, line, column, endLine } = point;
    // A newly confirmed replacement also expires older points in that
    // file, including edits that kept the same timestamp and byte count.
    this.entries = this.entries.slice(0, this.index + 1)
      .filter(entry => entry.path !== path || sameRevision(entry, point));
    this.entries.push(Object.freeze({ workspace, path, diagnostic, modified, size, fingerprint, line, column, endLine }));
    if (this.entries.length > 24) this.entries.shift();
    this.index = this.entries.length - 1;
    this.retain(files);
    return true;
  }

  destination(files: FileTabs, direction: -1 | 1) {
    const from = this.current;
    if (!from || !this.owns(files) || from.path !== files.active || (direction !== -1 && direction !== 1)) return;
    // Render sees the new tabs before the parent's layout effect prunes
    // history. Preview that same result without retiring an in-flight read.
    for (let i = this.index + direction; i >= 0 && i < this.entries.length; i += direction) {
      const target = this.entries[i];
      if (files.paths.includes(target.path) && !matches(from, target)) return target;
    }
  }

  atCurrentRead(files: FileTabs, origin: SourceLocator) {
    const from = this.current;
    return !!from && this.owns(files) && files.active === from.path && matches(from, origin(from));
  }

  begin(files: FileTabs, direction: -1 | 1, origin: SourceLocator): SourceStep | undefined {
    if (this.pending || !this.atCurrentRead(files, origin)) return;
    // On activation, make the surviving destination an actual neighbor.
    this.retain(files);
    const from = this.current;
    const to = this.destination(files, direction);
    if (!from || !to) return;
    const step = Object.freeze({ from, to, direction });
    this.pending = { files, step };
    return step;
  }

  cancel(step: SourceStep) {
    if (this.pending?.step === step) this.pending = undefined;
  }

  accept(files: FileTabs, step: SourceStep, read: SourceLocator) {
    if (this.pending?.step !== step) return false;
    const pending = this.pending;
    this.pending = undefined;
    if (pending.files !== files || this.current !== step.from || this.destination(files, step.direction) !== step.to ||
        !matches(step.to, read(step.to))) return false;
    this.index += step.direction;
    return true;
  }
}
