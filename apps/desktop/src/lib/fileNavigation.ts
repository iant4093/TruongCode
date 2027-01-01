// File links are hints for the workspace viewer. Only read_workspace_file
// decides whether a real path exists and is contained after following links.
import type { ReviewFile, WorkspaceDirectoryPage, WorkspaceDirectoryQuery, WorkspaceTreeListing } from '../contract';
import type { ToolChangeTarget } from './toolChange';
import type { TextBlock, ToolStepView, TurnRequest, TurnView } from './ledger';
import type { PromptLink } from './promptLinks';
import type { imageBudget } from './markdownImage';
import type { ReplyMediaSlot } from './replyMedia';
import { parseUnifiedDiff, type DiffFile, type DiffHunk } from './diff';
import type { HunkChoice } from './reviewHunks';
import type { ReviewFindLocation } from './reviewFind';
import { reviewHighlightKey } from './reviewHighlight';
import { validTabPath } from './fileTabs';
import { visibleWorkspacePath } from './visiblePath';
import { filePaths, matchesFileLabel } from './filePathCopy';
import {
  addDirectoryPage, restoreTreeFolders, verifiedDirectoryBranch, type DirectoryPages, type TreePosition,
} from './fileTree';
import { gitTicket } from './fileTreeGit';
import { filePoint } from './fileLocation';

export type FileTarget = { kind: 'file'; path: string; line?: number; column?: number; endLine?: number; heading?: string };
export type ReplyTarget = FileTarget | { kind: 'external'; url: string };
export interface FileNavigation {
  workspace: string;
  /** The active, visible primary transcript may label reviewed read requests. */
  showReadRequests?: boolean;
  /** Review jumps require an active session. Source links work without one. */
  sessionId?: string | null;
  /** A folder is an explicit Files tree jump, never a file or shell URL. */
  openFolder?: (path: string, anchor: HTMLElement) => void;
  /** Only an active sent prompt may expose a literal web destination. */
  openPromptLink?: (link: PromptLink, request: TurnRequest, anchor: HTMLElement) => void;
  /** Only the active primary transcript may act on a recorded turn edit. */
  currentTurn?: (turn: TurnView, tool: ToolStepView, anchor: HTMLElement) => boolean;
  /** Only the live, primary transcript may request explicit local media. */
  pictures?: {
    budget: ReturnType<typeof imageBudget>;
    clips?: ReplyMediaSlot;
    current: (turn: TurnView, block: TextBlock, anchor: HTMLElement) => boolean;
  };
  /** Tool sources must still belong to the exact displayed call when activated. */
  open: (target: ReplyTarget | ToolChangeTarget, anchor: HTMLElement, tool?: ToolStepView) => void;
}

const UNSAFE = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u202a-\u202e\u2060\u2066-\u2069\ufeff]/u;
const DEVICE = /^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?: *\.|$)/i;
const DRIVE = /^[A-Za-z]:\//;

/** Only a trailing slash expresses a directory. Keep a small relative
 * path language so shell commands, links and aliases stay inert. */
export function replyFolder(raw: string, workspace: string, code = false): string | null {
  if (!workspace || raw.length > 512 || !raw.endsWith('/') || raw.startsWith('/') ||
      /%(?:2f|5c|2e|25)/i.test(raw) || (code && raw.includes('%'))) return null;
  let path = raw.slice(0, -1);
  if (path.startsWith('./')) path = path.slice(2);
  else if (code && path.split('/', 1)[0]?.includes(' ')) return null;
  try { path = decodeURIComponent(path); } catch { return null; }
  if (!path || /[^\p{L}\p{M}\p{N}._ /-]|\p{Default_Ignorable_Code_Point}/u.test(path) ||
      /(?:^|\/)-/.test(path) || !visibleWorkspacePath(workspace, path)) return null;
  return path;
}

/** Preserve a mounted Files panel's listing owner (including opt-in Git
 * status). Otherwise deliver the single fresh listing with its exact jump. */
export interface TreeNavigation {
  listed?: () => WorkspaceTreeListing | null;
  cancelLookup?: () => void;
  incoming: WeakMap<TreePosition, {
    listing: WorkspaceTreeListing;
    page?: { pages: DirectoryPages; folders: ReadonlySet<string> };
  }>;
}

function treePaths(position: TreePosition, workspace: string,
  { files, limit }: Pick<WorkspaceTreeListing, 'files' | 'limit'>) {
  if (!position.jump || !visibleWorkspacePath(workspace, position.path) ||
      !Number.isInteger(limit) || limit < 1 || limit > 2000 ||
      !Array.isArray(files) || files.length > limit) return null;
  const prefix = position.path + '/';
  for (const file of files) {
    if (!matchesFileLabel(file) || !validTabPath(file.path) || !filePaths(workspace, file.path) ||
        (file.path.startsWith(prefix) && !visibleWorkspacePath(workspace, file.path))) return null;
  }
  return files.map(file => file.path);
}

export function listedTreeTarget(position: TreePosition, workspace: string,
  listing: Pick<WorkspaceTreeListing, 'files' | 'limit'>) {
  const paths = treePaths(position, workspace, listing);
  return paths && restoreTreeFolders(position, paths);
}

/** A capped listing can omit a file, and even a complete file listing can
 * omit an empty folder. A collision or malformed response is never a miss. */
export function omittedTreeQuery(position: TreePosition, workspace: string, listing: WorkspaceTreeListing) {
  const ticket = gitTicket(listing.git_ticket);
  if (!ticket || !position.jump || typeof listing.truncated !== 'boolean' ||
      (position.jump.kind === 'file' && !listing.truncated) ||
      (listing.git_scope !== undefined && listing.git_scope !== 'managed')) return null;
  const paths = treePaths(position, workspace, listing);
  const { path } = position;
  if (!paths || !validTabPath(path) || new Set(paths).size !== paths.length ||
      paths.some(p => p === path || p.startsWith(path + '/') || path.startsWith(p + '/'))) return null;
  if (position.jump.kind === 'directory') {
    if (replyFolder(path + '/', workspace) !== path || !verifiedDirectoryBranch(path)) return null;
    return { ticket, directory: { folder: path, focus: null, after: null } };
  }
  const split = path.lastIndexOf('/');
  const folder = split < 0 ? '' : path.slice(0, split);
  const focus = path.slice(split + 1);
  return { ticket, directory: { folder, focus, after: null } };
}

/** This receipt is consumed by one exact jump. Never extend the original
 * list of files, whose indices also identify optional Git markers. */
export function verifiedTreePage(position: TreePosition, workspace: string,
  query: WorkspaceDirectoryQuery, receipt: WorkspaceDirectoryPage | null, listing?: WorkspaceTreeListing) {
  if (!position.jump || query.after !== null) return null;
  const directory = position.jump.kind === 'directory';
  if (directory ? query.focus !== null || query.folder !== position.path :
      !query.focus || (query.folder ? query.folder + '/' : '') + query.focus !== position.path) return null;
  const pages = addDirectoryPage(new Map(), query, receipt, path =>
    validTabPath(path) && visibleWorkspacePath(workspace, path));
  if (!pages) return null;
  // Restore only branches confirmed by this new listing. The exact page
  // replaces its own subtree, so sampled descendants cannot reappear.
  const siblings = !directory && listing && position.expanded.length && query.folder
    ? listing.files.filter(file => !file.path.startsWith(query.folder + '/')).map(file => file.path) : [];
  const folders = directory ? verifiedDirectoryBranch(position.path) :
    restoreTreeFolders(position, [...siblings, position.path]);
  return folders ? { pages, folders } : null;
}

function positiveLine(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 && value <= 0xffff_ffff
    ? value : undefined;
}

/** Accept absolute paths only below the named workspace and on segment
 * boundaries. Never hand an absolute or drive-relative path to the viewer. */
export function fileTarget(raw: unknown, workspace: string, line?: number): FileTarget | null {
  if (typeof raw !== 'string' || raw.length > 8192 || raw !== raw.trim() || UNSAFE.test(raw)) return null;
  let path = raw.replaceAll('\\', '/');
  if (!workspace || path.startsWith('//') || path.startsWith('~')) return null;
  if (path.startsWith('/') || DRIVE.test(path)) {
    const prefix = workspace.replaceAll('\\', '/').replace(/\/+$/, '') + '/';
    const inside = DRIVE.test(prefix)
      ? path.slice(0, prefix.length).toLowerCase() === prefix.toLowerCase()
      : path.startsWith(prefix);
    if (!inside) return null;
    path = path.slice(prefix.length);
  }
  path = path.replace(/^(?:\.\/)+/, '');
  if (!validTabPath(path) || /[:*?"<>|]/.test(path) ||
      path.split('/').some((part) => DEVICE.test(part) || /[. ]$/.test(part))) return null;
  return line ? { kind: 'file', path, line } : { kind: 'file', path };
}

/** Parse before URL normalization so encoded separators, dot segments and
 * authority prefixes cannot be silently reinterpreted by the WebView. */
export function replyTarget(href: string, workspace: string): ReplyTarget | null {
  if (!href || href.length > 8192 || href !== href.trim() || UNSAFE.test(href)) return null;
  if (/^(https?:\/\/|mailto:)/i.test(href)) {
    if (href.includes('\\') || /^https?:\/\/[/?#\s]/i.test(href)) return null;
    try {
      if (UNSAFE.test(decodeURIComponent(href))) return null;
      const url = new URL(href);
      if (url.username || url.password || (url.protocol === 'mailto:' && !url.pathname)) return null;
      return { kind: 'external', url: url.href };
    } catch { return null; }
  }

  // Never mistake a reserved scheme followed by a number for a line jump.
  if (/^(?:javascript|data|vbscript|https?|blob|about|ftp|tauri|asset|opencode|shell):/i.test(href)) return null;
  let raw = href;
  if (/^file:/i.test(raw)) {
    if (!/^file:\/\/(?:localhost)?\/(?!\/)/i.test(raw)) return null;
    raw = raw.replace(/^file:\/\/(?:localhost)?/i, '').replace(/^\/(?=[a-z]:\/)/i, '');
  }
  if (raw.includes('?') || /^[a-z]:[^/\\]/i.test(raw) || /%(?:2f|5c)/i.test(raw)) return null;
  const point = filePoint(raw);
  if (point === null) return null;
  const suffix = point ? null : /(?:#L|:)(\d+)(?:-L?(\d+))?$/i.exec(raw);
  const line = point?.line ?? positiveLine(Number(suffix?.[1]));
  if (point) raw = raw.slice(0, point.index);
  let endLine: number | undefined;
  if (suffix) {
    const end = suffix[2] === undefined ? line : positiveLine(Number(suffix[2]));
    if (!line || !end || end < line) return null;
    if (end > line) endLine = end;
    raw = raw.slice(0, suffix.index);
  }
  // Split before decoding so a literal %23 in the filename stays part of
  // the path. A line suffix and a second fragment must never combine.
  const hash = raw.indexOf('#');
  try {
    const decoded = decodeURIComponent(hash < 0 ? raw : raw.slice(0, hash));
    if (/%[a-f0-9]{2}/i.test(decoded)) return null;
    const target = fileTarget(decoded, workspace, line);
    if (hash < 0 && target && point) return { ...target, column: point.column };
    if (hash < 0) return target && endLine ? { ...target, endLine } : target;
    if (!target || line || !/\.(?:md|markdown|mdx)$/i.test(target.path)) return null;

    const heading = decodeURIComponent(raw.slice(hash + 1));
    // Keep malformed or doubly encoded line jumps, separators and URL-like
    // fragments inert. The reader matches text in its own sanitized headings.
    if (heading !== heading.trim() || UNSAFE.test(heading) || /^L\d/i.test(heading) ||
        /[#:?\\/<>"\ud800-\udfff]|%[a-f0-9]{2}/iu.test(heading) ||
        !/[\p{Alphabetic}\p{N}_-]/u.test(heading)) return null;
    return { ...target, heading };
  } catch { return null; }
}

function changeLine(file?: DiffFile): number | undefined {
  const hunk = file?.hunks[0];
  if (!hunk) return undefined;
  return positiveLine(hunk.lines.find((line) => line.kind === 'add')?.newLine ?? hunk.newStart);
}

/** Prefer the actual workspace-relative path from the host diff, including
 * after a directory change. Literal tool paths are not URL-encoded links. */
export function toolFileTarget(
  tool: Pick<ToolStepView, 'name' | 'status' | 'arguments' | 'output' | 'isError' | 'diff'>,
  workspace: string,
): FileTarget | null {
  if (tool.status !== 'completed' || tool.isError ||
      !['read', 'write', 'edit', 'multiedit', 'apply_patch'].includes(tool.name)) return null;
  if (tool.name !== 'read' && tool.diff) {
    const changed = parseUnifiedDiff(tool.diff).find((file) => file.newPath);
    if (changed) return fileTarget(changed.newPath, workspace, changeLine(changed));
  }
  if (!tool.arguments || typeof tool.arguments !== 'object' || Array.isArray(tool.arguments)) return null;
  const args = tool.arguments as Record<string, unknown>;
  if (tool.name === 'apply_patch') {
    const patch = args.patch ?? args.patchText;
    if (typeof patch !== 'string' || patch.length > 1_048_576) return null;
    const header = /^\*\*\* (?:Update|Add) File: ([^\r\n]+)(?:\r?\n\*\*\* Move to: ([^\r\n]+))?/m.exec(patch);
    if (header) return fileTarget(header[2] ?? header[1], workspace);
    const changed = parseUnifiedDiff(patch).find((file) => file.newPath);
    return changed ? fileTarget(changed.newPath, workspace, changeLine(changed)) : null;
  }
  const path = args.path ?? args.filePath ?? args.file_path;
  if (tool.name !== 'read') return fileTarget(path, workspace);
  // The read tool also lists directories and returns images and PDFs. Only
  // text has numbered rows. A page or image offset is not a source location.
  if (args.pages || /^(?:--- Page \d+ ---|Read image successfully: )/.test(tool.output)) {
    return fileTarget(path, workspace);
  }
  const first = positiveLine(Number(/^(\d+): /.exec(tool.output)?.[1]));
  if (tool.output && !first && !tool.output.startsWith('[End of file.')) return null;
  const offset = positiveLine(args.offset);
  const line = offset ?? first;
  const target = fileTarget(path, workspace, line);
  // Negative offsets resolve through the first returned line. A missing or
  // invalid limit is not a range, and a large sum must never wrap around.
  const limit = positiveLine(args.limit);
  const relative = typeof args.offset === 'number' && Number.isSafeInteger(args.offset) && args.offset < 0;
  if (!target || !line || !limit || limit <= 1 || (args.offset !== undefined && !offset && !relative)) return target;
  const endLine = positiveLine(line + limit - 1);
  return endLine ? { ...target, endLine } : target;
}

// A rendered header only identifies a hunk. Derive the line exclusively
// from the loaded patch, including when the UI shows a partial preview.
function chosenHunkLine(hunk: DiffHunk) {
  let oldRows = 0;
  let newRows = 0;
  let addition: number | undefined;
  let before: number | undefined;
  let after: number | undefined;
  let removed = false;
  for (const row of hunk.lines) {
    if (row.oldLine !== null) oldRows++;
    if (row.newLine !== null) newRows++;
    if (row.kind === 'add') addition ??= positiveLine(row.newLine);
    else if (row.kind === 'remove') removed = true;
    else if (removed) after ??= positiveLine(row.newLine);
    else before = positiveLine(row.newLine);
  }
  const valid = (start: number, count: number) => count === 0
    ? start === 0 || positiveLine(start)
    : positiveLine(start) && positiveLine(start + count - 1);
  if (oldRows !== hunk.oldCount || newRows !== hunk.newCount ||
      !valid(hunk.oldStart, oldRows) || !valid(hunk.newStart, newRows)) return;
  // Removed lines have no destination. Prefer the first surviving line
  // following the deletion, then the preceding line on the new side.
  return addition ?? (removed ? after ?? before ?? positiveLine(hunk.newStart) : undefined);
}

export function reviewFileTarget(file: ReviewFile, workspace: string, choice?: HunkChoice): FileTarget | null {
  if (file.status === 'deleted') return null;
  const [parsed, extra] = parseUnifiedDiff(file.diff);
  const hunk = choice && parsed && !extra && parsed.newPath === file.path && !file.binary &&
    choice.count === parsed.hunks.length && Number.isSafeInteger(choice.index) ? parsed.hunks[choice.index] : undefined;
  const line = hunk && hunk.header === choice?.header ? chosenHunkLine(hunk) : undefined;
  return fileTarget(file.path, workspace, line ?? changeLine(parsed));
}

// Build once per displayed file, not once per keystroke or scroll event.
// A diff row is a hint for a fresh workspace read, never a source of bytes.
export function reviewFindTargets(file: ReviewFile, workspace: string) {
  if (file.status === 'deleted' || file.binary || file.truncated) return null;
  const target = fileTarget(file.path, workspace);
  if (!target) return null;
  const [patch, extra] = parseUnifiedDiff(file.diff);
  if (!patch || extra || patch.newPath !== file.path || patch.additions !== file.additions ||
      patch.deletions !== file.deletions) return null;
  const original = file.status === 'renamed' ? file.old_path : file.path;
  if (!original || (patch.oldPath !== original && !(file.status === 'added' && patch.oldPath === null))) return null;
  let end = 0;
  for (const hunk of patch.hunks) {
    if (!chosenHunkLine(hunk) || (hunk.newCount && hunk.newStart <= end)) return null;
    if (hunk.newCount) end = hunk.newStart + hunk.newCount - 1;
  }
  return ({ row, start }: ReviewFindLocation): FileTarget | null => {
    if (row.file !== file || row.side !== 'new' || !positiveLine(row.line) || !Number.isSafeInteger(start) || start < 0) return null;
    const [, h, i] = row.key.split(':').map(Number);
    const source = patch.hunks[h]?.lines[i];
    if (!source || row.key !== reviewHighlightKey(0, h, i) || source.newLine !== row.line ||
        start >= source.text.length || /[\uDC00-\uDFFF]/.test(source.text.charAt(start))) return null;
    return { ...target, line: row.line, column: start + 1 };
  };
}

export function fileTargetLabel(target: FileTarget) {
  const suffix = target.line ? ' at line ' + target.line : target.heading ? ' at heading ' + target.heading : '';
  return 'Open ' + target.path + suffix + (target.line && target.column ? ', column ' + target.column : '');
}
