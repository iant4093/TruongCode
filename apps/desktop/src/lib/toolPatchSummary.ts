import { parseUnifiedDiff, type DiffFile } from './diff';
import type { ToolStepView } from './ledger';
import { visibleWorkspacePath } from './visiblePath';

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

type Action = 'add' | 'update' | 'delete';
type Header = { path: string; action: Action };
const actions: Action[] = ['add', 'update', 'delete'];
const past = { add: 'added', update: 'updated', delete: 'deleted' };
const nouns = { add: 'addition', update: 'update', delete: 'deletion' };

// The native inline diff budget. Reject oversized inputs before splitting or
// parsing, even for a collapsed row that is later expanded.
function bounded(text: string) {
  if (!text || text.length > 1_048_576 || text.includes('\0') || /\r(?!\n)/.test(text)) return false;
  let rows = 0;
  for (let i = text.indexOf('\n'); i !== -1; i = text.indexOf('\n', i + 1)) {
    if (++rows > 20_000) return false;
  }
  return new TextEncoder().encode(text).length <= 1_048_576;
}

// Count only exact top-level operations. A '+' line inside a context patch
// can look just like the '+++' header of an unrelated unified diff.
function contextHeaders(text: string): Header[] | undefined {
  const lines = text.split('\n');
  if (lines[0] !== '*** Begin Patch' || lines.pop() !== '*** End Patch') return;
  const headers: Header[] = [];
  for (let i = 1; i < lines.length;) {
    const match = /^\*\*\* (Add|Update|Delete) File: (.+)$/.exec(lines[i++]);
    if (!match || headers.length >= 128) return;
    const action = match[1].toLowerCase() as Action;
    headers.push({ action, path: match[2] });
    let chunk = false;
    let changed = false;
    while (i < lines.length) {
      const line = lines[i];
      if (line === '*** End of File') {
        if (action !== 'update' || !changed) return;
        i++;
        break;
      }
      if (line.startsWith('*** ')) break;
      if (action === 'delete') return;
      i++;
      if (action === 'update' && (line === '@@' || line.startsWith('@@ '))) {
        if (chunk && !changed) return;
        chunk = changed = false;
        continue;
      }
      if (line[0] !== '+' && !(action === 'update' && (line[0] === '-' || line[0] === ' '))) return;
      chunk = true;
      if (line[0] !== ' ') changed = true;
    }
    if (action === 'update' && !changed) return;
  }
  return headers;
}

function headers(text: string, workspace: string, request: boolean) {
  if (!bounded(text)) return;
  let result: Header[] | undefined;
  if (request && text.startsWith('*** Begin Patch')) {
    result = contextHeaders(text.replaceAll('\r\n', '\n').replace(/\n$/, ''));
  } else {
    // Reuse the complete native display validator. Declared hunk counts,
    // not the contents of any added or removed line, delimit file sections.
    const diff = request && !text.endsWith('\n') ? text + '\n' : text;
    result = recordedChangeFiles(diff, workspace, 'apply_patch')?.map(file => ({
      path: file.newPath ?? file.oldPath ?? '',
      action: !file.oldPath ? 'add' : file.newPath ? 'update' : 'delete',
    }));
  }
  if (!result?.length) return;
  const seen = new Set<string>();
  for (const { path } of result) {
    if (!visibleWorkspacePath(workspace, path) || /[<>]|(?:\[(?:redacted|hidden|omitted)\])/i.test(path)) return;
    const key = path.normalize('NFC').toLowerCase();
    if (seen.has(key)) return;
    seen.add(key);
  }
  return result;
}

function requestHeaders(args: unknown, workspace: string) {
  if (!args || typeof args !== 'object' || Array.isArray(args) || Object.keys(args).length !== 1) return;
  const values = args as Record<string, unknown>;
  const text = Object.hasOwn(values, 'patch') ? values.patch : Object.hasOwn(values, 'patchText') ? values.patchText : undefined;
  return typeof text === 'string' ? headers(text, workspace, true) : undefined;
}

function label(files: Header[], state?: 'actual' | 'request') {
  const { path, action } = files[0];
  const more = files.length > 1 ? ' +' + (files.length - 1) + ' more' : '';
  const actual = state === 'actual';
  let lead = '';
  let counts = '';
  if (state && files.length === 1) {
    lead = actual ? past[action][0].toUpperCase() + past[action].slice(1) + ' '
      : 'Requested ' + nouns[action] + ' · ';
  } else if (state) {
    if (!actual) lead = 'Requested · ';
    counts = ' · ' + actions.flatMap(kind => {
      const n = files.filter(file => file.action === kind).length;
      return n ? [n + ' ' + (actual ? past[kind] : nouns[kind] + (n > 1 ? 's' : ''))] : [];
    }).join(', ');
  }
  const characters = Array.from(path);
  const space = 84 - lead.length - more.length - counts.length;
  const short = characters.length <= space ? path : characters.slice(0, space - 1).join('') + '…';
  return { path: lead + short + more, fields: counts, label: lead + short + more + counts };
}

/** Plain argument formatter. Accept only visible relative paths. Transcript
 * and Inspector additionally check the displayed workspace and lifecycle. */
export function patchArgumentSummary(args: unknown) {
  const files = requestHeaders(args, '/');
  return files ? label(files).label : 'patch';
}

const generic = { label: 'patch', path: 'patch', fields: '' };

export function patchCallSummary(tool: ToolStepView, workspace?: string) {
  if (tool.name.toLowerCase() !== 'apply_patch') return;
  if (tool.name !== 'apply_patch' || !workspace || !tool.messageId || !tool.callId ||
      tool.truncated !== false || tool.images.length || !['running', 'completed', 'error'].includes(tool.status) ||
      tool.isError !== (tool.status === 'error')) return generic;
  if (tool.diff !== null) {
    if (tool.status !== 'completed' || (tool.changeChecked && !tool.resultId)) return generic;
    const files = headers(tool.diff, workspace, false);
    return files ? label(files, 'actual') : generic;
  }
  // An omitted saved change is authoritative. An unconfirmed request is
  // never evidence that any file changed, regardless of the output text.
  if (tool.changeChecked) return generic;
  const requested = requestHeaders(tool.arguments, workspace);
  return requested ? label(requested, 'request') : generic;
}
