import { historyKey } from './historyNamespace';

/** One display choice for every Markdown and HTML reader on this device.
 * Never store the file, mode, selection or reading position. */
export const READER_WIDTH_KEY = historyKey('truongcode.ui.readerWidth.v1');

export function savedReaderWidth(): boolean {
  try {
    return localStorage.getItem(READER_WIDTH_KEY) === 'full';
  } catch {
    return false;
  }
}

export function saveReaderWidth(wide: boolean): void {
  try {
    localStorage.setItem(READER_WIDTH_KEY, wide ? 'full' : 'column');
  } catch {
    // The viewer can still reflow this document without device storage.
  }
}
