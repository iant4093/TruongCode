import { useLayoutEffect, useMemo, useState, type RefObject } from 'react';
import type { WorkspaceFileMatch } from '../contract';
import { MAX_COMPOSER_ITEMS, mentionQuery, type ComposerTrigger } from './composer';
import { mentionablePath } from './fileMention';
import { matchesFileLabel } from './filePathCopy';
import { sanitizeNotificationText } from './notifications';
import { isPrivateCommand } from './secretCommands';
import { isTauri } from './tauri';
import { visibleWorkspacePath } from './visiblePath';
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
  field: RefObject<HTMLTextAreaElement | null>;
  trigger: ComposerTrigger | null;
}

interface Answer {
  request: object;
  rows: ReturnType<typeof composerFileRows>;
}

interface FileGesture {
  owner: object;
  end: number;
  token: string;
  query: string;
}

function activeToken(editor: HTMLTextAreaElement, owner: object, workspace: string): FileGesture | null {
  const end = editor.selectionStart;
  if (!end || end !== editor.selectionEnd) return null;
  // Include @ and one preceding separator, even inside a very long draft.
  const text = editor.value;
  const suffix = text.slice(Math.max(0, end - QUERY_LIMIT - 2), end);
  if (!suffix.includes('@') || isPrivateCommand(text)) return null;
  const span = mentionQuery(suffix, suffix.length);
  if (!span) return null;
  const query = composerFileQuery(workspace, span.query);
  return query ? { owner, end, token: span.query, query } : null;
}

/** One cancellable, metadata-only search for this editor. A click or edit
 * arms it, never merely mounting a restored draft or receiving a focus bump. */
export function useComposerFiles({ workspace, owner, current, field, trigger }: PromptSearch) {
  const schedule = useWorkspaceFileSearch();
  const [armed, setArmed] = useState<FileGesture | null>(null);
  const [answer, setAnswer] = useState<Answer | null>(null);
  const query = current && armed?.owner === owner && trigger?.kind === 'mention' &&
    trigger.end === armed.end && trigger.query === armed.token ? armed.query : null;
  // A fresh object also separates A → B → A edits, even when the text and
  // caret happen to match again before the first response arrives.
  const request = useMemo(() => query ? {} : null,
    [query, current, workspace, trigger, armed]);

  useLayoutEffect(() => {
    if (!request || !current || !query || !trigger) {
      setAnswer(null);
      setArmed(null);
      return;
    }
    const editor = field.current;
    const { start, end, query: token } = trigger;
    const valid = () => editor?.isConnected && field.current === editor && !editor.ownerDocument.hidden &&
      editor.ownerDocument.activeElement === editor &&
      !editor.disabled && !editor.readOnly && !editor.dataset.composing && !editor.closest('[inert], [hidden]') &&
      editor.selectionStart === end && editor.selectionEnd === end && editor.value.slice(start, end) === '@' + token &&
      current();
    if (!valid()) {
      setAnswer({ request, rows: null });
      return;
    }
    const finish = (rows: Answer['rows']) => {
      setAnswer({ request, rows: valid() ? rows : null });
    };
    return schedule({
      workspace, query, limit: LIMIT, delay: 160,
      result: rows => finish(composerFileRows(workspace, rows)),
      error: () => finish(null),
    });
  }, [field, request, current, query, trigger, workspace, schedule]);

  const active = request && answer?.request === request ? answer : null;
  const pending = !!request && !active;
  const rows = active?.rows;
  const failed = active?.rows === null;
  const hint = pending ? 'Searching workspace files…'
    : failed ? 'Workspace search unavailable. Press Esc to dismiss.'
    : rows?.partial ? 'Some workspace files were omitted.'
    : rows && rows.paths.length > MAX_COMPOSER_ITEMS ? 'Showing the top ' + MAX_COMPOSER_ITEMS + ' files.'
    : null;
  return {
    query, paths: rows?.paths, pending, incomplete: pending || failed || !!rows?.partial, hint,
    arm: () => {
      const editor = field.current;
      setArmed(current && editor && isTauri() ? activeToken(editor, owner, workspace) : null);
    },
    clear: () => setArmed(null),
  };
}
