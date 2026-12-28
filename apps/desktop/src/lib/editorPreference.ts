import { historyKey } from './historyNamespace';
import type { OpenInEditor } from '../contract';
import {
  EDITOR_NAMES, FALLBACK_OPEN_IN_EDITORS, isExternalEditor, isExternalTerminal,
  type EditorOption, type ExternalEditorId,
} from './openIn';

export const EXTERNAL_EDITOR_KEY = historyKey('truongcode.ui.externalEditor.v1');

export interface EditorPreference {
  editors: readonly OpenInEditor[];
  selected: ExternalEditorId | null;
  onChange: (value: string) => void;
}

export function savedExternalEditor(): ExternalEditorId | null {
  try {
    const id = localStorage.getItem(EXTERNAL_EDITOR_KEY);
    return isExternalEditor(id) ? id : null;
  } catch {
    return null;
  }
}

// Build a fresh inventory for each host response or deliberate choice. Never
// trust an editor preference on the wire. A missing IDE can be used again on
// another workspace without writing the temporary fallback to the device.
export function editorInventory(rows: readonly OpenInEditor[], selected: ExternalEditorId | null): EditorOption[] {
  const result: EditorOption[] = [...FALLBACK_OPEN_IN_EDITORS];
  if (!Array.isArray(rows) || rows.length > 32) return result;
  for (const row of rows) {
    if (row?.available !== true || rows.filter((it) => it?.id === row.id).length !== 1) continue;
    const { id, label } = row;
    if (isExternalEditor(id)) {
      result.push({ id, label: EDITOR_NAMES[id], available: true, ...(selected === id && { preferred: true }) });
    } else if (isExternalTerminal(id) && typeof label === 'string' && label.trim()) {
      result.push({ id, label, available: true });
    }
  }
  return result;
}

export function saveExternalEditor(editors: readonly OpenInEditor[], value: string): boolean {
  try {
    if (value === 'auto') localStorage.removeItem(EXTERNAL_EDITOR_KEY);
    else if (isExternalEditor(value) && editorInventory(editors, null).some(({ id }) => id === value)) {
      localStorage.setItem(EXTERNAL_EDITOR_KEY, value);
    } else return false;
    return localStorage.getItem(EXTERNAL_EDITOR_KEY) === (value === 'auto' ? null : value);
  } catch {
    return false;
  }
}
