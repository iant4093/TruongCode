import { useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import type { WorkspaceFileMatch } from '../contract';
import { changedRange } from './attachmentMentions';
import { MAX_COMPOSER_ITEMS, mentionQuery, type ComposerTrigger } from './composer';
import type { DirectoryEdit } from './directoryIntent';
import { mentionablePath } from './fileMention';
import { matchesFileLabel } from './filePathCopy';
import { activeFilePaths, type FileTabs } from './fileTabs';
import { sanitizeNotificationText } from './notifications';
import { isPrivateCommand } from './secretCommands';
import { isTauri } from './tauri';
import { visibleWorkspacePath } from './visiblePath';
import { workspaceMention } from './workspaceContext';
import { useWorkspaceFileSearch } from './workspaceFileSearch';

const LIMIT = 50;
const QUERY_LIMIT = 512;
const protectedToken = /(?:^|\/)(?:sk[-_]|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA|gsk_|xai-|fw_)/i;
const privateName = /(?:^|\/)(?:authorization|bearer|secret|token|password|passwd|cookie|api[-_]?key|access[-_]?key)(?:$|[-_.])/i;
const opaque = /^[a-f0-9]{8}-[a-f0-9-]{4,}$|^[a-z0-9]{32,}$/i;

function safePath(workspace: string, path: string) {
  return visibleWorkspacePath(workspace, path) && mentionablePath(path);
}

/** Forward just one file-like token. Reject session links, URIs and
 * recognizable credentials before scheduling any native work. */
export function composerFileQuery(workspace: string, raw: string): string | null {
  if (!raw || raw.length > QUERY_LIMIT || /[^\p{L}\p{N}\p{M}._/\\+-]/u.test(raw)) return null;
  const query = raw.replaceAll('\\', '/');
  const candidate = query.endsWith('/') ? query.slice(0, -1) : query;
  if (!candidate || protectedToken.test(query) || privateName.test(query) || opaque.test(query) ||
      sanitizeNotificationText(query, '', query.length) !== query || !safePath(workspace, candidate)) return null;
  return query;
}

/** A tab is a local name hint only. Its stored path supplies no read
 * authority and must never be added back into fresh workspace results. */
export function composerOpenFiles(workspace: string, sessionId: string | null, tabs?: FileTabs): string[] {
  if (!tabs || tabs.workspace !== workspace || tabs.root !== sessionId) return [];
  return activeFilePaths(tabs).filter(path => safePath(workspace, path) &&
    !protectedToken.test(path) && !privateName.test(path) && !opaque.test(path) &&
    sanitizeNotificationText(path, '', path.length) === path.replace(/\s+/g, ' '));
}

/** The menu is a sample, never proof that these are the only matches. */
export function composerSample(workspace: string, files: readonly string[]): string[] {
  return [...new Set(files.filter(path => safePath(workspace, path)))];
}

export function composerFileRows(workspace: string, rows: WorkspaceFileMatch[]) {
  if (!Array.isArray(rows) || rows.length > LIMIT) return null;
  const paths = new Set<string>();
  let partial = false;
  for (const row of rows) {
    if (!safePath(workspace, row?.path) || !matchesFileLabel(row)) {
      partial = true;
      continue;
    }
    paths.add(row.path);
  }
  return { paths: [...paths], partial };
}

interface PromptSearch {
  workspace: string;
  owner: object;
  current?: () => boolean;
  lookupCurrent?: () => boolean;
  field: RefObject<HTMLTextAreaElement | null>;
  trigger: ComposerTrigger | null;
}

interface Answer {
  request: object;
  rows: ReturnType<typeof composerFileRows>;
}

interface TypedToken {
  owner: object;
  start: number;
  text: string;
}

interface FileGesture {
  owner: object;
  end: number;
  token: string;
  query: string;
  lines: string | null;
  typed: boolean;
}

function activeToken(editor: HTMLTextAreaElement) {
  const end = editor.selectionStart;
  if (!end || end !== editor.selectionEnd) return null;
  // Include @ and one preceding separator, even inside a very long draft.
  const text = editor.value;
  const suffix = text.slice(Math.max(0, end - QUERY_LIMIT - 18), end);
  if (!suffix.includes('@') || isPrivateCommand(text)) return null;
  const span = mentionQuery(suffix, suffix.length);
  if (!span) return null;
  return { start: end - span.query.length - 1, end, token: span.query };
}

// Typing after a paste, history recall, or restored draft must not turn
// the old @ into a review gesture. Track only this bounded live token.
function authoredToken(
  owner: object, editor: HTMLTextAreaElement, previous: TypedToken | null,
  span: NonNullable<ReturnType<typeof activeToken>>, edit?: DirectoryEdit | 'composition',
): TypedToken | null {
  const { start, end } = span;
  const text = '@' + span.token;
  const same = previous?.owner === owner && previous.start === start;
  if (edit === 'composition') return same && previous.text === text ? previous : null;
  if (!edit || !['insertText', 'insertCompositionText', 'insertFromComposition',
    'deleteContentBackward', 'deleteContentForward'].includes(edit.inputType)) return null;
  const range = changedRange(edit.before, editor.value, edit.selection, end);
  const insertedEnd = range.end + editor.value.length - edit.before.length;
  const typedAt = range.start <= start && insertedEnd === end;
  const continued = same && range.start > start && range.end === start + previous.text.length &&
    insertedEnd === end && edit.before.slice(start, range.end) === previous.text;
  return typedAt || continued ? { owner, start, text } : null;
}

/** One cancellable, metadata-only search for this editor. A click or edit
 * arms it, never merely mounting a restored draft or receiving a focus bump. */
export function useComposerFiles({ workspace, owner, current, lookupCurrent, field, trigger }: PromptSearch) {
  const schedule = useWorkspaceFileSearch();
  const typed = useRef<TypedToken | null>(null);
  const [armed, setArmed] = useState<FileGesture | null>(null);
  const [answer, setAnswer] = useState<Answer | null>(null);
  // A blur cancels the lookup, but returning to its still-visible token must
  // not turn Enter into a send or substitute an older menu sample. Retain only
  // an opaque identity, invalidated by an edit, caret move or owner change.
  const tokenScope = useMemo(() => ({}), [owner, workspace, trigger]);
  const [interrupted, setInterrupted] = useState<object | null>(null);
  // Local gates still retire this gesture. Only the metadata lookup can
  // survive an unrelated command refresh, never a pending click or preview.
  const lookup = current && (lookupCurrent ?? current);
  const query = lookup && armed?.owner === owner && trigger?.kind === 'mention' &&
    trigger.end === armed.end && trigger.query === armed.token ? armed.query : null;
  // A fresh object also separates A → B → A edits, even when the text and
  // caret happen to match again before the first response arrives.
  const request = useMemo(() => query ? {} : null,
    [query, lookup, workspace, trigger, armed]);
  const action = useMemo(() => ({}), [request, current]);

  useLayoutEffect(() => {
    if (!request || !lookup || !query || !trigger) {
      setAnswer(null);
      setArmed(null);
      return;
    }
    const editor = field.current;
    const { start, end, query: token } = trigger;
    const valid = () => !!editor?.isConnected && field.current === editor && !editor.ownerDocument.hidden &&
      editor.ownerDocument.activeElement === editor &&
      !editor.disabled && !editor.readOnly && !editor.dataset.composing && !editor.closest('[inert], [hidden]') &&
      editor.selectionStart === end && editor.selectionEnd === end && editor.value.slice(start, end) === '@' + token &&
      lookup();
    if (!valid()) {
      setAnswer({ request, rows: null });
      return;
    }
    const finish = (rows: Answer['rows']) => {
      setAnswer({ request, rows: valid() ? rows : null });
    };
    return schedule({
      workspace, query, limit: LIMIT, delay: 160, current: valid,
      result: rows => finish(composerFileRows(workspace, rows)),
      error: () => finish(null),
    });
  }, [field, request, lookup, query, trigger, workspace, schedule]);

  const active = request && answer?.request === request ? answer : null;
  const pending = !!request && !active;
  const rows = active?.rows;
  const failed = active?.rows === null;
  // An explicit retry of that token also needs fresh rows before selection.
  const needsResult = interrupted === tokenScope && !rows;
  const hint = needsResult && !request
    ? 'File search paused. Edit the mention or click after it to search again. Press Esc to keep it as text.'
    : pending ? 'Searching workspace files…'
    : failed ? 'Workspace search unavailable. Press Esc to dismiss.'
    : rows?.partial ? 'Some workspace files were omitted.'
    : rows && rows.paths.length > MAX_COMPOSER_ITEMS ? 'Showing the top ' + MAX_COMPOSER_ITEMS + ' files.'
    : null;
  return {
    query, paths: rows?.paths, pending, needsResult, incomplete: needsResult || pending || failed || !!rows?.partial, hint,
    lines: query ? armed?.lines ?? null : null,
    action, review: rows && armed?.typed ? action : null,
    arm: (edit?: DirectoryEdit | 'composition') => {
      const editor = field.current;
      const span = current && editor && isTauri() ? activeToken(editor) : null;
      typed.current = editor && span ? authoredToken(owner, editor, typed.current, span, edit) : null;
      const mention = span && workspaceMention(span.token);
      const query = mention && composerFileQuery(workspace, mention.token);
      setArmed(query && span && mention ? {
        owner, end: span.end, token: span.token, query, lines: mention.lines, typed: !!typed.current,
      } : null);
    },
    clear: (reason?: 'blur') => {
      typed.current = null;
      setArmed(null);
      setInterrupted(reason === 'blur' && (request || needsResult) ? tokenScope : null);
    },
  };
}
