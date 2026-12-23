import type { FileTarget } from './fileNavigation';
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
