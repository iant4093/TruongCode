import { changedRange } from './attachmentMentions';

/** Kept in the live composer only. No draft, path or identity survives a
 * restore. A choice from the file index covers just that exact edit. */
export interface DirectoryIntent {
  authored: number;
  files?: readonly string[];
}

export interface DirectoryEdit {
  before: string;
  inputType: string;
  selection?: { start: number; end: number };
  caret?: number;
  files?: readonly string[];
}

export function advanceDirectoryIntent(
  previous: DirectoryIntent | null, next: string, edit: DirectoryEdit,
): DirectoryIntent | null {
  const { before, inputType, selection, caret, files } = edit;
  const command = next.trimStart();
  if (!command.startsWith('/') || inputType.startsWith('history')) return null;
  if (files) return { authored: 3, files };
  // WebKit can omit inputType. The field also captures paste and drop at
  // their source, including menu and transcript insertions.
  const typed = !inputType || inputType === 'insertText' ||
    inputType === 'insertCompositionText' || inputType === 'insertFromComposition';
  const { start, end } = changedRange(before, next, selection, caret);
  if (!typed && !inputType.startsWith('delete') &&
      (selection?.start !== start || selection.end !== end)) return null;

  // Only count the initial, contiguous run of manually authored characters.
  // A pasted /c never becomes a command by appending d or changing its path.
  const offset = next.length - command.length;
  const oldOffset = before.length - before.trimStart().length;
  const delta = next.length - before.length;
  let authored = 0;
  while (authored < 3 && command[authored]?.toLowerCase() === '/cd'[authored]) {
    const index = offset + authored;
    if (index >= start && index < end + delta) {
      if (!typed) break;
    } else {
      const oldIndex = index < start ? index : index - delta;
      if (!previous || previous.files || authored >= previous.authored ||
          oldIndex !== oldOffset + authored) break;
    }
    authored++;
  }
  return authored ? { authored } : null;
}
