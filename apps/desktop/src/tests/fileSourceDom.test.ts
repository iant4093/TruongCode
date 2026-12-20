// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FileSource, type FileContextActions } from '../components/FileSource';
import type { WorkspaceFileContent } from '../contract';
import { effectiveKeymap, resolveKeymapAction } from '../lib/keymap';
import { sourceFingerprint } from '../lib/sourceComments';
import {
  addMessageQuote, composePromptWithQuotes, removeMessageQuote, type QuoteDraft,
} from '../lib/messageQuotes';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const file: WorkspaceFileContent = {
  path: 'src/a.rs', name: 'a.rs', dir: 'src', extension: 'rs', language: 'Rust',
  size: 100, mtime_ms: 1, binary: false, truncated: false,
  content: 'outside\r\n  let x = 2;\r\n\r\n\treturn x;\r\nend',
};

let container: HTMLDivElement;
let root: Root;
const add = vi.fn<(draft: QuoteDraft) => void>();
const context: FileContextActions = {
  onAdd: add,
  shortcut: 'Ctrl+Shift+L',
  ariaShortcut: 'Control+Shift+L',
  matches: (event) => resolveKeymapAction(event, effectiveKeymap({}, false), false) === 'addFileSelection',
};

function render(source = file, actions: FileContextActions | undefined = context) {
  act(() => root.render(createElement(FileSource, { file: source, context: actions })));
}

const line = (n: number) => container.querySelector<HTMLButtonElement>('[data-line="' + n + '"] button')!;
const attach = () => container.querySelector<HTMLButtonElement>('.file-context-bar button')!;
function shortcut() {
  const event = new KeyboardEvent('keydown', { key: 'L', code: 'KeyL', ctrlKey: true, shiftKey: true, cancelable: true });
  act(() => { window.dispatchEvent(event); });
  return event;
}

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  add.mockReset();
});
afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

describe('File context for a chat', () => {
  it('captures a reversed range with layout and line provenance, and supports dedupe and removal', () => {
    render();
    expect(attach().disabled).toBe(true);
    act(() => line(4).click());
    act(() => { line(2).dispatchEvent(new MouseEvent('click', { bubbles: true, shiftKey: true })); });
    expect(container.querySelectorAll('[data-selected]')).toHaveLength(3);
    expect(attach().getAttribute('aria-keyshortcuts')).toBe('Control+Shift+L');
    expect(shortcut().defaultPrevented).toBe(true);
    expect(add).toHaveBeenCalledOnce();
    const draft = add.mock.calls[0]![0];
    expect(draft.detail).toBe('src/a.rs:2-4');
    const { quotes } = addMessageQuote([], draft, { id: 's1' });
    expect(composePromptWithQuotes('Explain', quotes)).toBe(
      'Quoted context:\n> [File · src/a.rs:2-4]   let x = 2;\n>\n> \treturn x;\n\nExplain',
    );
    expect(addMessageQuote(quotes, draft, { id: 's2' }).added).toBe(false);
    expect(removeMessageQuote(quotes, 's1')).toEqual([]);
  });

  it('captures complete lines from native text selection and excludes a zero-offset endpoint', () => {
    render();
    const range = document.createRange();
    const text = (n: number) => container.querySelector('[data-line="' + n + '"] code')!.firstChild!;
    range.setStart(text(2), 4);
    range.setEnd(text(5), 0);
    act(() => {
      const selection = document.getSelection()!;
      selection.removeAllRanges();
      selection.addRange(range);
      document.dispatchEvent(new Event('selectionchange'));
    });
    act(() => attach().click());
    expect(add).toHaveBeenCalledWith({
      role: 'file', turnId: '', messageId: null, detail: 'src/a.rs:2-4', text: '  let x = 2;\n\n\treturn x;',
    });
  });

  it('supports keyboard extension, respects unbinding and drops selection when the file changes', () => {
    render(file, { ...context, matches: () => false, shortcut: '' });
    act(() => line(1).click());
    act(() => { line(1).dispatchEvent(new KeyboardEvent('keydown', {
      key: 'ArrowDown', shiftKey: true, bubbles: true,
    })); });
    expect(line(2).getAttribute('aria-pressed')).toBe('true');
    expect(document.activeElement).toBe(line(2));
    expect(shortcut().defaultPrevented).toBe(false);
    render({ ...file, content: 'new\ncontent' });
    expect(attach().disabled).toBe(true);
    expect(shortcut().defaultPrevented).toBe(false);
    expect(add).not.toHaveBeenCalled();
  });

  it('never silently truncates the selected source, even above ordinary quote limits', () => {
    render({ ...file, truncated: true, content: 'z'.repeat(2000) + '\n' + 'x'.repeat(12001) + '\npartial' });
    act(() => line(3).click());
    expect(attach().disabled).toBe(true);
    expect(container.textContent).toContain('incomplete');
    act(() => line(2).click());
    expect(attach().disabled).toBe(true);
    act(() => line(1).click());
    act(() => attach().click());
    const { quotes } = addMessageQuote([], add.mock.calls[0]![0], { id: 's1' });
    expect(composePromptWithQuotes('?', quotes)).toContain('z'.repeat(2000));
  });

  it('allows notes on complete blank lines, blocks partial anchors and refuses to clip long comments', async () => {
    const source = { ...file, content: '\n' + 'x'.repeat(12_001) + '\npartial', truncated: true };
    const fingerprint = await sourceFingerprint(source);
    const digest = vi.spyOn(crypto.subtle, 'digest');
    const item = { first: 2, last: 2, id: '1'.repeat(32), body: 'Long line', fingerprint };
    const save = vi.fn(() => null);
    render(source, { ...context, comments: { draft: false, items: [item], save } });
    await act(async () => { await Promise.all(digest.mock.results.map((result) => result.value)); });
    const action = (id: string) => container.querySelector<HTMLButtonElement>('[data-source-focus="' + id + '"]')!;
    act(() => line(1).click());
    expect(attach().disabled).toBe(true);
    expect(action('new').disabled).toBe(false);
    act(() => line(3).click());
    expect(attach().disabled).toBe(true);
    expect(action('new').disabled).toBe(true);
    act(() => action('list').click());
    const quote = Array.from(container.querySelectorAll<HTMLButtonElement>('.source-comment button'))
      .find((button) => button.textContent === 'Add to chat')!;
    act(() => quote.click());
    expect(container.querySelector('[role=alert]')?.textContent).toContain('exceed 12,000');
    expect(add).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalled();
  });

  it('keeps the original passive viewer when no chat is writable', () => {
    act(() => root.render(createElement(FileSource, { file })));
    expect(attach()).toBeNull();
    expect(line(1)).toBeNull();
    expect(container.querySelectorAll('code')).toHaveLength(5);
    expect(shortcut().defaultPrevented).toBe(false);
  });
});
