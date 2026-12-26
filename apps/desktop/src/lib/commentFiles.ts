import { applyMention, mentionQuery } from './composer';
import { composerFileQuery, composerFileRows } from './composerFiles';
import type { WorkspaceFileMatch } from '../contract';
import { isPrivateCommand } from './secretCommands';

/** This scope only authorizes a guarded filename search. The result is
 * ordinary comment text, never an attachment, quote or file handle. */
export interface CommentProject {
  workspace: string;
  owner: object;
  current(): boolean;
}

export interface CommentToken {
  start: number;
  end: number;
  query: string;
}

type Edit = Pick<InputEvent, 'inputType' | 'data' | 'isComposing'>;

/** The whole token must have been typed in this editor. Resuming a stored
 * comment, pasting, undoing, or moving the caret cannot arm a search. */
export function typedCommentToken(
  previous: CommentToken | null, before: string, value: string, end: number, edit: Edit,
): CommentToken | null {
  if (edit.isComposing || !Number.isSafeInteger(end) || end < 1 || end > value.length ||
      value.length > 8192 || (end < value.length && !/\s/u.test(value[end]!)) || isPrivateCommand(value)) return null;
  const span = mentionQuery(value, end);
  if (!span || span.query.length > 512) return null;
  if (edit.inputType === 'insertText') {
    const data = edit.data;
    if (!data || data.length > 2 || Array.from(data).length !== 1 || /[\p{Cc}\p{Cs}]/u.test(data)) return null;
    const at = end - data.length;
    if (at < 0 || value !== before.slice(0, at) + data + before.slice(at)) return null;
    if (!span.query && data === '@' && at === span.start && !previous) return span;
    if (previous?.end !== at) return null;
  } else if (edit.inputType === 'deleteContentBackward') {
    if (!previous || previous.end <= end || previous.end - end > 2 ||
        value !== before.slice(0, end) + before.slice(previous.end)) return null;
  } else return null;
  if (previous.start !== span.start || before.slice(previous.start, previous.end) !== '@' + previous.query) return null;
  return span;
}

export function commentFileQuery(workspace: string, token: CommentToken | null) {
  return token ? composerFileQuery(workspace, token.query) : null;
}

export function commentCompletions(
  workspace: string, rows: WorkspaceFileMatch[], value: string, token: CommentToken, limit: number,
) {
  const answer = composerFileRows(workspace, rows);
  if (!answer) return [];
  return answer.paths.filter(path => {
    const next = applyMention(value, token, path).value;
    return next.length <= limit * 2 && Array.from(next).length <= limit;
  }).slice(0, 10);
}
