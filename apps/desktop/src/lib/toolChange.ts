import type { SessionReview } from '../contract';
import { parseUnifiedDiff, type DiffFile, type DiffHunkLine } from './diff';
import { fileTarget, toolFileTarget, type FileTarget } from './fileNavigation';
import type { ToolStepView } from './ledger';
import { reviewAnchorKey } from './reviewComments';
import { visibleWorkspacePath } from './visiblePath';

export interface ToolChangeTarget {
  kind: 'change';
  path: string;
  side: 'new' | 'old';
  text: string;
  line: number | null;
  /** Restored edits have no stored coordinates. Require the whole replacement. */
  replacement?: string[];
  restoredPatch?: PatchChange['status'];
}

export interface ToolChangeRequest {
  target: ToolChangeTarget;
  workspace: string;
  sessionId: string;
}

type ChangeTool = Pick<ToolStepView,
  'name' | 'status' | 'isError' | 'truncated' | 'diff' | 'arguments' | 'output' | 'changeChecked'>;

// The normal inspector tolerates incomplete patches. Navigation needs
// canonical workspace paths and trustworthy, non-overlapping coordinates.
const MAX_PATCH_FILES = 200; // Same bound as session review.
const MAX_PATCH_LENGTH = 1_048_576;
const pathKey = (path: string) => path.normalize('NFC').toLowerCase();

function verifiedFiles(diff: string, workspace: string): DiffFile[] | null {
  if (!diff || diff.length > MAX_PATCH_LENGTH || diff.includes('\0')) return null;
  const files = parseUnifiedDiff(diff);
  if (!files.length || files.length > MAX_PATCH_FILES) return null;
  // Count the original headers too. A tolerant parser could otherwise strip
  // whitespace, a timestamp, or an extra path before we validate the paths.
  const headers = [...diff.matchAll(/^--- ([^\r\n]+)\r?\n\+\+\+ ([^\r\n]+)\r?$/gm)];
  if (headers.length !== files.length) return null;
  const seen = new Set<string>();
  for (const [index, file] of files.entries()) {
    const path = file.newPath ?? file.oldPath;
    if (!path || fileTarget(path, workspace)?.path !== path || seen.has(pathKey(path)) ||
        (file.oldPath && file.newPath && file.oldPath !== file.newPath)) return null;
    seen.add(pathKey(path));
    const header = headers[index];
    if (header[1].replace(/\t$/, '') !== (file.oldPath ? 'a/' + path : '/dev/null') ||
        header[2].replace(/\t$/, '') !== (file.newPath ? 'b/' + path : '/dev/null')) return null;
    let oldEnd = 0;
    let newEnd = 0;
    for (const hunk of file.hunks) {
      const { oldStart, newStart, oldCount, newCount } = hunk;
      if (oldStart < oldEnd || newStart < newEnd || (!oldStart && oldCount) || (!newStart && newCount) ||
          (!file.oldPath && oldCount) || (!file.newPath && newCount) ||
          hunk.lines.filter((line) => line.kind !== 'add').length !== oldCount ||
          hunk.lines.filter((line) => line.kind !== 'remove').length !== newCount) return null;
      oldEnd = oldStart + oldCount;
      newEnd = newStart + newCount;
      if (oldEnd > 0x1_0000_0000 || newEnd > 0x1_0000_0000) return null;
    }
  }
  return files;
}

export function completeSavedChange(diff: string, workspace: string, name: string): boolean {
  return recordedChangeFiles(diff, workspace, name) !== null;
}

/** A display-only view of the exact native file sections. Navigation
 * separately requires the stricter source and Review target checks. */
export function recordedChangeFiles(diff: string, workspace: string, name: string): DiffFile[] | null {
  if (!diff.startsWith('--- ') || !diff.endsWith('\n')) return null;
  // Compare the complete parsed layout with the approved input. Hunk
  // contents can themselves resemble ---/+++ headers. Keep navigation's
  // more conservative checks separate from this display-only validation.
  const files = parseUnifiedDiff(diff);
  if (!files.length || files.length > (name === 'apply_patch' ? 128 : 1)) return null;
  const lines = diff.replace(/\r\n/g, '\n').split('\n');
  let index = 0;
  const seen = new Set<string>();
  for (const file of files) {
    const path = file.newPath ?? file.oldPath;
    if (!path || seen.has(path) || !visibleWorkspacePath(workspace, path) ||
        (file.newPath && file.oldPath && file.newPath !== file.oldPath) ||
        lines[index++] !== '--- ' + (file.oldPath ? 'a/' + path : '/dev/null') ||
        lines[index++] !== '+++ ' + (file.newPath ? 'b/' + path : '/dev/null')) return null;
    seen.add(path);
    // The native writer emits only the headers for an empty add/delete.
    if (file.newPath && file.oldPath && !file.additions && !file.deletions) return null;
    let oldEnd = 0;
    let newEnd = 0;
    for (const hunk of file.hunks) {
      const { oldCount, newCount } = hunk;
      const oldAt = hunk.oldStart - Number(oldCount > 0);
      const newAt = hunk.newStart - Number(newCount > 0);
      if (lines[index++] !== hunk.header || !hunk.header.endsWith(' @@') || hunk.section ||
          oldAt < oldEnd || oldAt - oldEnd !== newAt - newEnd || (!oldCount && !newCount) ||
          (!file.oldPath && oldCount) || (!file.newPath && newCount)) return null;
      oldEnd = oldAt + oldCount;
      newEnd = newAt + newCount;
      if (!Number.isSafeInteger(oldEnd) || !Number.isSafeInteger(newEnd)) return null;
      let before = 0;
      let after = 0;
      for (const line of hunk.lines) {
        if (line.kind !== 'add') before++;
        if (line.kind !== 'remove') after++;
        const prefix = line.kind === 'add' ? '+' : line.kind === 'remove' ? '-' : ' ';
        if (lines[index++] !== prefix + line.text ||
            (line.noNewline && lines[index++] !== '\\ No newline at end of file')) return null;
      }
      if (before !== oldCount || after !== newCount) return null;
    }
  }
  return index === lines.length - 1 ? files : null;
}

function verifiedFile(diff: string, workspace: string): DiffFile | null {
  const files = verifiedFiles(diff, workspace);
  return files?.length === 1 ? files[0] : null;
}

function* changes(file: DiffFile) {
  for (const hunk of file.hunks) {
    let block: DiffHunkLine[] = [];
    for (const line of hunk.lines) {
      if (line.kind !== 'context') block.push(line);
      else if (block.length) {
        yield block;
        block = [];
      }
    }
    if (block.length) yield block;
  }
}

function restoredEdit(tool: ChangeTool, workspace: string): ToolChangeTarget | null {
  if (tool.changeChecked) return null;
  if (tool.name !== 'edit' || !tool.arguments || typeof tool.arguments !== 'object') return null;
  const args = tool.arguments as Record<string, unknown>;
  const path = fileTarget(args.path, workspace)?.path;
  const before = args.old_string ?? args.oldString;
  const after = args.new_string ?? args.newString;
  if (!path || tool.output.split('\n', 1)[0] !== 'Edited ' + path + ' (1 replacement)' ||
      typeof before !== 'string' || typeof after !== 'string' || !before ||
      before.length + after.length > 32_768 || before === after) return null;

  // Strip unchanged line context. Partial lines and non-contiguous edits
  // will fail the exact block comparison in the fresh session review.
  const rows = (text: string) => text ? text.replaceAll('\r\n', '\n').replace(/\n$/, '').split('\n') : [];
  const oldRows = rows(before);
  const newRows = rows(after);
  let start = 0;
  while (start < oldRows.length && oldRows[start] === newRows[start]) start++;
  while (start < Math.min(oldRows.length, newRows.length) && oldRows.at(-1) === newRows.at(-1)) {
    oldRows.pop();
    newRows.pop();
  }
  const added = newRows.slice(start);
  const removed = oldRows.slice(start);
  const text = (added.length ? added : removed).find((row) => row.trim());
  if (!text) return null;
  const replacement = [...removed.map((row) => '-' + row), ...added.map((row) => '+' + row)];
  return { kind: 'change', path, side: added.length ? 'new' : 'old', text, line: null, replacement };
}

export interface PatchChange {
  target: ToolChangeTarget;
  file: FileTarget | null;
  status: 'added' | 'modified' | 'deleted';
}

function liveTarget(file: DiffFile): ToolChangeTarget | null {
  for (const block of changes(file)) {
    const added = block.some((line) => line.kind === 'add');
    const row = block.find((line) => line.kind === (added ? 'add' : 'remove') && line.text.trim());
    if (!row) continue;
    const path = added ? file.newPath : file.oldPath;
    const line = added ? row.newLine : row.oldLine;
    if (path && line) return { kind: 'change', path, side: added ? 'new' : 'old', text: row.text, line };
  }
  return null;
}

// Restored unified arguments must describe the entire replacement. The
// inspector's forgiving parser can otherwise ignore trailing lines after
// the declared counts or recover from a malformed header.
function completePatch(patch: string, files: DiffFile[]): boolean {
  const lines = patch.replaceAll('\r\n', '\n').split('\n');
  let at = 0;
  for (const file of files) {
    while (lines[at] === '') at++;
    if (lines[at++] !== '--- ' + (file.oldPath ? 'a/' + file.oldPath : '/dev/null') ||
        lines[at++] !== '+++ ' + (file.newPath ? 'b/' + file.newPath : '/dev/null')) return false;
    for (const hunk of file.hunks) {
      if (lines[at++] !== hunk.header) return false;
      for (const row of hunk.lines) {
        const sign = row.kind === 'add' ? '+' : row.kind === 'remove' ? '-' : ' ';
        if (lines[at++] !== sign + row.text) return false;
        if (row.noNewline && lines[at++] !== '\\ No newline at end of file') return false;
      }
    }
  }
  return at === lines.length || (at === lines.length - 1 && lines[at] === '');
}

function unifiedChanges(patch: string, workspace: string, restored: boolean): PatchChange[] {
  const files = verifiedFiles(patch, workspace);
  if (!files || (restored && !completePatch(patch, files))) return [];
  return patchEntries(files, workspace, restored);
}

function patchEntries(files: DiffFile[], workspace: string, restored: boolean): PatchChange[] {
  const entries: PatchChange[] = [];
  for (const file of files) {
    const target = liveTarget(file);
    if (!target) return [];
    const status = !file.oldPath ? 'added' : file.newPath ? 'modified' : 'deleted';
    if (restored) {
      const blocks = [...changes(file)];
      if (blocks.length !== 1) return [];
      target.replacement = blocks[0].map((row) => (row.kind === 'add' ? '+' : '-') + row.text);
      target.restoredPatch = status;
    }
    // A restored argument is just a hint. Only a native diff can offer a
    // direct source action. Review rechecks restored hints before display.
    const source = !restored && file.newPath
      ? fileTarget(file.newPath, workspace, target.side === 'new' ? target.line ?? undefined : undefined) : null;
    entries.push({ target, file: source, status });
  }
  return entries;
}

// The context dialect has no line numbers. Accept one complete block per
// path. A move or a Delete File header alone has no provable row to match.
function contextChanges(patch: string, workspace: string): PatchChange[] {
  const lines = patch.replaceAll('\r\n', '\n').replace(/\n$/, '').split('\n');
  if (lines[0] !== '*** Begin Patch' || lines.pop() !== '*** End Patch') return [];
  const entries: PatchChange[] = [];
  const seen = new Set<string>();
  for (let i = 1; i < lines.length;) {
    const header = /^\*\*\* (Add|Update) File: (.+)$/.exec(lines[i++]);
    const path = header?.[2];
    if (!path || fileTarget(path, workspace)?.path !== path || seen.has(pathKey(path)) ||
        entries.length === MAX_PATCH_FILES) return [];
    seen.add(pathKey(path));
    const status = header[1] === 'Add' ? 'added' : 'modified';
    const replacement: string[] = [];
    let complete = false;
    let added = false;
    while (i < lines.length && !lines[i].startsWith('*** ')) {
      const line = lines[i++];
      if (status === 'modified' && /^@@(?: |$)/.test(line) && !replacement.length) continue;
      if (status === 'modified' && line.startsWith(' ')) {
        complete = replacement.length > 0;
        continue;
      }
      if (complete || (!line.startsWith('+') && (status === 'added' || added || !line.startsWith('-')))) return [];
      added ||= line.startsWith('+');
      replacement.push(line);
    }
    if (status === 'modified' && lines[i] === '*** End of File') i++;
    const side = added ? 'new' : 'old';
    const text = replacement.find((line) => line.startsWith(added ? '+' : '-') && line.slice(1).trim())?.slice(1);
    if (!text) return [];
    entries.push({
      status, file: null,
      target: { kind: 'change', path, side, text, line: null, replacement, restoredPatch: status },
    });
  }
  return entries;
}

/** null denotes a non-patch step. Never silently use the first of several
 * files, or fall through to model arguments after a malformed native diff. */
export function toolPatchChanges(tool: ChangeTool, workspace: string): PatchChange[] | null {
  if (!['apply_patch', 'patch'].includes(tool.name)) return null;
  if (tool.status !== 'completed' || tool.isError || tool.truncated) return [];
  if (tool.diff !== null) return unifiedChanges(tool.diff, workspace, false);
  if (tool.changeChecked) return [];
  if (tool.name !== 'apply_patch' || !tool.arguments || typeof tool.arguments !== 'object') return [];
  const args = tool.arguments as Record<string, unknown>;
  const patch = args.patch ?? args.patchText;
  if (Object.keys(args).length !== 1 || typeof patch !== 'string' || patch.includes('\0') ||
      patch.length > MAX_PATCH_LENGTH) return [];
  const entries = patch.startsWith('*** Begin Patch')
    ? contextChanges(patch, workspace) : unifiedChanges(patch, workspace, true);
  const noun = entries.length === 1 ? ' file' : ' files';
  return tool.output === 'Applied patch to ' + entries.length + noun ? entries : [];
}

export function toolChangeTarget(tool: ChangeTool, workspace: string): ToolChangeTarget | null {
  const patch = toolPatchChanges(tool, workspace);
  if (patch) return patch.length === 1 ? patch[0].target : null;
  if (tool.status !== 'completed' || tool.isError || tool.truncated ||
      !['edit', 'multiedit'].includes(tool.name)) return null;
  if (tool.diff === null) return restoredEdit(tool, workspace);
  const file = verifiedFile(tool.diff, workspace);
  return file ? liveTarget(file) : null;
}

export interface TimelineTargets {
  file?: FileTarget | null;
  change?: ToolChangeTarget | null;
  choices?: PatchChange[];
}

/** Normalize literal native headers before the tolerant inspector parser
 * sees them. An absolute label must already be inside this checkout. Do
 * not let an argument, a suffix, or URL decoding repair a rejected path. */
function liveDiffFiles(diff: string, workspace: string) {
  if (!diff || diff.length > MAX_PATCH_LENGTH || diff.includes('\0')) return null;
  const root = workspace.replaceAll('\\', '/').replace(/\/+$/, '') + '/';
  const drive = /^[A-Za-z]:\//;
  const header = (label: string, side: 'a/' | 'b/') => {
    if (label === '/dev/null') return label;
    const prefixed = label.startsWith(side);
    const literal = prefixed ? label.slice(2) : label;
    if (!drive.test(root) && literal.includes('\\')) return null;
    const raw = literal.replaceAll('\\', '/');
    const absolute = raw.startsWith('/') || drive.test(raw);
    if (!prefixed && !absolute) return null;
    const target = fileTarget(raw, workspace);
    if (!target || (absolute ? raw.slice(root.length) : raw) !== target.path) return null;
    return side + target.path;
  };
  const patch = diff.replace(/^--- ([^\r\n]+)\r?\n\+\+\+ ([^\r\n]+)\r?$/gm,
    (_, oldLabel: string, newLabel: string) => {
      const before = header(oldLabel, 'a/');
      const after = header(newLabel, 'b/');
      return before && after ? '--- ' + before + '\n+++ ' + after : '\0';
    });
  const files = verifiedFiles(patch, workspace);
  if (!files || !completePatch(patch, files)) return null;
  for (const file of files) {
    // A newly created or deleted empty file has just the two labels.
    if (!file.hunks.length && file.oldPath && file.newPath) return null;
    if (file.hunks.some((hunk) => !hunk.lines.some((line) => line.kind !== 'context'))) return null;
  }
  return files;
}

function patchTargets(entries: PatchChange[]): TimelineTargets {
  if (entries.length > 1) return { choices: entries };
  const single = entries[0];
  return single ? { file: single.file, change: single.target } : {};
}

/** Source and Review actions for a tool row share a single interpretation
 * of the live diff. A present but incomplete diff never falls back to input. */
export function timelineTargets(tool: ChangeTool, workspace: string): TimelineTargets {
  if (tool.status !== 'completed' || tool.isError) return {};
  if (tool.diff === null) {
    if (tool.changeChecked) return {};
    const patch = toolPatchChanges(tool, workspace);
    if (patch) return patchTargets(patch);
    if (tool.name === 'read') {
      // An empty result, directory listing or media receipt cannot attest
      // to a text source. Media keeps its separate stored attachment UI.
      if (!/^(?:[1-9]\d*: |\[End of file\.)/.test(tool.output)) return {};
      return { file: toolFileTarget(tool, workspace) };
    }
    if (tool.truncated) return {};
    const change = restoredEdit(tool, workspace);
    if (change) return { file: fileTarget(change.path, workspace), change };
    if (tool.name === 'write') {
      const file = toolFileTarget(tool, workspace);
      const path = /^(?:Wrote|Created) (.+) \(\d+ bytes\)$/.exec(tool.output.split('\n', 1)[0])?.[1];
      if (file && path === file.path) return { file };
    }
    return {};
  }
  if (tool.truncated || !['write', 'edit', 'multiedit', 'apply_patch', 'patch'].includes(tool.name)) return {};
  const files = liveDiffFiles(tool.diff, workspace);
  if (!files) return {};
  if (files.length !== 1) {
    return tool.name === 'apply_patch' || tool.name === 'patch'
      ? patchTargets(patchEntries(files, workspace, false)) : {};
  }
  const file = files[0];
  const change = tool.name === 'write' ? null : liveTarget(file);
  const line = file.hunks[0]?.lines.find((row) => row.kind === 'add')?.newLine;
  return {
    file: file.newPath ? fileTarget(file.newPath, workspace, line ?? undefined) : null,
    change,
  };
}

export function matchesTimelineFile(tool: ChangeTool, workspace: string, target: FileTarget) {
  if (target.heading !== undefined) return false;
  const { file, choices } = timelineTargets(tool, workspace);
  const source = file ?? choices?.find((row) => row.file?.path === target.path)?.file;
  return !!source && source.path === target.path && source.line === target.line && source.endLine === target.endLine;
}

function matchesBlock(block: DiffHunkLine[], replacement: string[]): boolean {
  return replacement.length === block.length &&
    block.every((row, index) => replacement[index] === (row.kind === 'add' ? '+' : '-') + row.text);
}

/** No closest-line or first-file fallback. An undone edit, a stale result or
 * two matching restored replacements should never highlight another change. */
export function resolveToolChange(review: SessionReview, request: ToolChangeRequest): string | null {
  const { sessionId, workspace, target } = request;
  if (review.session_id !== sessionId || (review.source ?? 'session') !== 'session') return null;
  const files = review.files.filter((file) => pathKey(file.path) === pathKey(target.path));
  const [file] = files;
  if (files.length !== 1 || file.path !== target.path || file.binary || file.truncated || file.old_path || file.status === 'renamed') return null;
  const parsed = verifiedFile(file.diff, workspace);
  if (!parsed || (parsed.newPath ?? parsed.oldPath) !== target.path) return null;
  const { side, text, line, replacement } = target;
  if (!text.trim() || (!line && !replacement)) return null;
  if (target.restoredPatch) {
    // A patch's persisted completion confirms the count, not the directory
    // it ran in. Refuse a duplicate block elsewhere or an incomplete review.
    if (!replacement || review.totals.truncated || file.status !== target.restoredPatch) return null;
    for (const other of review.files) {
      if (other === file || other.binary || !other.diff) continue;
      const candidate = verifiedFile(other.diff, workspace);
      if (!candidate || other.truncated) return null;
      for (const block of changes(candidate)) if (matchesBlock(block, replacement)) return null;
    }
  }
  let result: string | null = null;
  for (const block of changes(parsed)) {
    if (replacement && !matchesBlock(block, replacement)) continue;
    const match = block.find((row) => row.kind === (side === 'new' ? 'add' : 'remove') &&
      row.text === text && (line === null || (side === 'new' ? row.newLine : row.oldLine) === line));
    if (!match) continue;
    const number = side === 'new' ? match.newLine : match.oldLine;
    if (!number || result) return null;
    result = reviewAnchorKey(side, number);
  }
  return result;
}
