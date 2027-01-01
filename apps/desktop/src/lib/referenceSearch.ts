import type { FileTarget } from './fileNavigation';
import { fileQueryTarget } from './files';
import { inlineFile } from './inlineFile';
import { visibleWorkspacePath } from './visiblePath';

// This is a search seed, never a substitute path. Only a fresh picker choice
// may navigate. Do not search an absolute target that happened to be local.
export function referenceQuery(target: FileTarget, anchor: HTMLElement, workspace: string): string | undefined {
  const text = anchor.matches('code[data-inline-file]') ? anchor.textContent : anchor.dataset.replyLink;
  if (!text || text.length > 512 || /^(?:[a-z]:|[\\/])/i.test(text) || target.heading ||
      !visibleWorkspacePath(workspace, target.path)) return;
  const file = inlineFile(text, workspace);
  if (!file || file.path !== target.path || file.line !== target.line || file.column !== target.column ||
      file.endLine !== target.endLine) return;
  return file.path + (file.line ? ':' + file.line + (file.column ? ':' + file.column : '') : '');
}

// A moved picker result may have a new folder or extension. Use just the
// visible file stem, with no path or line instruction for its replacement.
export function selectedFileQuery(path: string, workspace: string): string | undefined {
  if (typeof path !== 'string' || path.length > 512 || /[:\\]/.test(path) ||
      !visibleWorkspacePath(workspace, path)) return;
  const name = path.slice(path.lastIndexOf('/') + 1);
  const dot = name.lastIndexOf('.');
  const query = dot > 0 ? name.slice(0, dot) : name;
  if (!visibleWorkspacePath(workspace, query) || fileQueryTarget(query).query !== query) return;
  return query;
}
