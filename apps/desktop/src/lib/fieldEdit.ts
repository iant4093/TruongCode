// DOM helpers behind the T27 editable-field context menu (Cut / Copy / Paste /
// Select all) and the generic link/selection fallbacks. Kept out of the React
// component so the native-input plumbing can be unit-tested under jsdom.
//
// Controlled React inputs only update when the value changes through the
// native prototype setter (or a native editing command) and an `input` event
// fires; assigning `el.value` directly updates React's value tracker and the
// change is swallowed. `setFieldValue` therefore uses the prototype setter and
// dispatches a bubbling `input` event. When the browser supports native
// editing commands (`insertText` / `delete`), those run first so the edit is
// also undo-friendly and fires the same input event React listens to.
import { copyToClipboard, readClipboardText } from './clipboard';
import {
  clampTextRange,
  deleteTextRange,
  replaceTextRange,
  type TextRange,
} from './contextMenu';

export type EditableField = HTMLInputElement | HTMLTextAreaElement;

/** Input types whose value supports caret/selection operations. */
const SELECTABLE_INPUT_TYPES = new Set(['text', 'search', 'url', 'tel', 'email', 'password']);

/** True for textarea + text-like `<input>` elements (not checkboxes, number…). */
export function isTextField(el: Element | null | undefined): el is EditableField {
  if (!el) return false;
  if (el instanceof HTMLTextAreaElement) return true;
  if (el instanceof HTMLInputElement) {
    const type = (el.getAttribute('type') ?? 'text').toLowerCase();
    return SELECTABLE_INPUT_TYPES.has(type);
  }
  return false;
}

/** Password controls allow paste and caret operations, but their selected
 * value must never flow to the app's clipboard helpers or a menu label. */
export function isMaskedField(el: Element | null): boolean {
  return el instanceof HTMLInputElement && el.type === 'password';
}

export interface FieldSelection extends TextRange {
  text: string;
  value: string;
}

/** Read + clamp the field's current selection (supports reversed selections). */
export function readFieldSelection(el: EditableField): FieldSelection {
  let rawStart: number | null = null;
  let rawEnd: number | null = null;
  try {
    rawStart = el.selectionStart;
    rawEnd = el.selectionEnd;
  } catch {
    rawStart = null;
    rawEnd = null;
  }
  if (isMaskedField(el)) {
    const start = rawStart ?? 0;
    return { start, end: rawEnd ?? start, text: '', value: '' };
  }
  const value = el.value;
  const range = clampTextRange(value, rawStart ?? value.length, rawEnd ?? rawStart ?? value.length);
  return { ...range, text: value.slice(range.start, range.end), value };
}

/** Human label for the edit menu's aria-label (aria-label → placeholder → name). */
export function fieldLabel(el: EditableField): string {
  if (isMaskedField(el)) return 'Protected field';
  const label = el.getAttribute('aria-label') ?? '';
  const placeholder = el.getAttribute('placeholder') ?? '';
  const name = el.getAttribute('name') ?? '';
  const raw = [label, placeholder, name].find((value) => value.trim().length > 0) ?? '';
  const clean = raw.replace(/\s+/g, ' ').trim();
  if (clean.length === 0) return 'Text field';
  return clean.length > 48 ? `${clean.slice(0, 47)}…` : clean;
}

/** Focus the field and restore a stored selection (no scroll jump). */
export function focusFieldRange(el: EditableField, range: TextRange): void {
  el.focus({ preventScroll: true });
  try {
    el.setSelectionRange(range.start, range.end);
  } catch {
    // Some input types do not expose selection; focus alone is still useful.
  }
}

function nativeValueSetter(el: EditableField): ((value: string) => void) | null {
  const proto =
    el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const descriptor = Object.getOwnPropertyDescriptor(proto, 'value');
  return descriptor?.set ? descriptor.set.bind(el) : null;
}

/**
 * Set a controlled input's value through the native prototype setter and fire
 * a bubbling `input` event so React's onChange sees the change (undo stack
 * aside, this is the fallback when native editing commands are unavailable).
 */
export function setFieldValue(el: EditableField, value: string, caret: number): void {
  const setter = nativeValueSetter(el);
  if (setter) {
    setter(value);
  } else {
    el.value = value;
  }
  const position = Math.max(0, Math.min(caret, value.length));
  try {
    el.setSelectionRange(position, position);
  } catch {
    // ignore unsupported selection
  }
  let event: Event;
  try {
    event = new InputEvent('input', { bubbles: true, inputType: 'insertText', data: null });
  } catch {
    event = new Event('input', { bubbles: true });
  }
  el.dispatchEvent(event);
}

/**
 * Insert `text` at `[start, end)` in the field. Tries the native
 * `insertText` command first (undo-friendly, fires input), then falls back to
 * the React-compatible setter + input event. The fallback callback runs
 * before that event, so editors can record a non-native history step.
 */
export function insertFieldText(
  el: EditableField,
  range: TextRange,
  text: string,
  beforeFallback?: () => void,
): { value: string; caret: number } {
  const before = el.value;
  const expected = replaceTextRange(before, range.start, range.end, text);
  focusFieldRange(el, range);
  if (typeof document.execCommand === 'function') {
    try {
      if (document.execCommand('insertText', false, text)) {
        if (el.value === expected.value) {
          try {
            el.setSelectionRange(expected.caret, expected.caret);
          } catch {
            // ignore
          }
          return { value: el.value, caret: expected.caret };
        }
        // A partial native edit already changed the selection. Fall back
        // to the original replacement so it can never be applied twice.
      }
    } catch {
      // execCommand blocked — fall through to the setter path.
    }
  }
  beforeFallback?.();
  setFieldValue(el, expected.value, expected.caret);
  return { value: expected.value, caret: expected.caret };
}

/** Delete `[start, end)` from the field (native `delete` when available). */
export function deleteFieldRange(
  el: EditableField,
  range: TextRange,
): { value: string; caret: number } {
  const before = el.value;
  const expected = deleteTextRange(before, range.start, range.end);
  focusFieldRange(el, range);
  if (typeof document.execCommand === 'function') {
    try {
      if (document.execCommand('delete')) {
        if (el.value === expected.value) {
          try {
            el.setSelectionRange(expected.caret, expected.caret);
          } catch {
            // ignore
          }
          return { value: el.value, caret: expected.caret };
        }
        // As for insertion, recover using the original selection.
      }
    } catch {
      // fall through
    }
  }
  setFieldValue(el, expected.value, expected.caret);
  return { value: expected.value, caret: expected.caret };
}

function activeEditor(el: EditableField): boolean {
  return el.isConnected && isTextField(el) && !el.matches(':disabled') &&
    !el.dataset.composing && !el.closest('[inert],[hidden]') &&
    (pasteTargets.get(el)?.current?.() ?? true);
}

function canCopyField(el: EditableField): boolean {
  return activeEditor(el) && !isMaskedField(el);
}

/** Capture the editor behind the menu. A composer can reuse the same
 * textarea for another chat, including one with identical draft text. */
export function fieldSelectionCheck(el: EditableField, range: TextRange): () => boolean {
  if (!activeEditor(el)) return () => false;
  const type = el.type;
  // Keep the password value out of the menu snapshot. Paste can be
  // initiated at a caret even when no text is selected.
  const value = isMaskedField(el) ? undefined : el.value;
  const sameOwner = fieldOwnerCheck(el);
  return () => activeEditor(el) && el.type === type && sameOwner() &&
    (value === undefined || el.value === value) &&
    (el.selectionStart === null ? range.start === range.end :
      el.selectionStart === range.start && el.selectionEnd === range.end);
}

type ClipboardGuard = (fallback?: HTMLTextAreaElement) => boolean;

/** Recheck at dispatch, and again before a delayed clipboard fallback. */
export async function copyFieldSelection(
  el: EditableField,
  range: TextRange,
  current?: ClipboardGuard,
): Promise<boolean> {
  if (!canCopyField(el)) return false;
  const { value, type } = el;
  const safe = clampTextRange(value, range.start, range.end);
  const selected = value.slice(safe.start, safe.end);
  if (selected.length === 0) return false;
  return copyToClipboard(selected, (fallback) =>
    canCopyField(el) && el.type === type && el.value === value && (!current || current(fallback)));
}

/**
 * Cut: copy the selected text first (so a clipboard failure never deletes the
 * selection), then delete it through the React-compatible input path.
 */
export async function cutFieldSelection(
  el: EditableField,
  range: TextRange,
  current?: ClipboardGuard,
): Promise<boolean> {
  if (!canCopyField(el) || el.readOnly) return false;
  const { value, type } = el;
  const safe = clampTextRange(value, range.start, range.end);
  if (safe.end === safe.start) return false;
  const writable = () => canCopyField(el) && el.type === type && !el.readOnly && el.value === value;
  const copied = await copyFieldSelection(el, safe, current);
  if (!copied || !writable() || (current && !current())) return false;
  // Focus handlers can redirect to another control. Never issue a native
  // Delete command there or edit a source that changed during focus.
  el.focus({ preventScroll: true });
  if (document.activeElement !== el || !writable()) return false;
  deleteFieldRange(el, safe);
  return true;
}

/** Select everything in a field and focus it. */
export function selectAllField(el: EditableField): void {
  el.focus({ preventScroll: true });
  try {
    el.select();
    if (el.selectionStart === 0 && el.selectionEnd === el.value.length) return;
  } catch {
    // fall through
  }
  try {
    el.setSelectionRange(0, el.value.length);
  } catch {
    // ignore
  }
}

// Re-exported so existing menu imports/tests keep one clipboard read path.
export { readClipboardText } from './clipboard';

export type PasteOutcome = 'ok' | 'empty' | 'failed';

// Native paste events carry the original DataTransfer. Context-menu Paste
// reads only text, and must never imply trusted clipboard metadata.
type PasteTarget = {
  owner: object;
  /** Native events can supersede the owner before the next React commit. */
  current?: () => boolean;
  revision?: () => number;
  /** An editor may bind only its identity and keep native text insertion. */
  handle?: (text: string, range: TextRange, transfer: DataTransfer | null) => boolean;
  history?: {
    available: (redo: boolean) => boolean;
    apply: (redo: boolean) => void;
    undoShortcut: boolean;
    redoShortcut: boolean;
  };
  plain?: {
    current: () => boolean;
    shortcut: boolean;
    insert: (text: string, range: TextRange) => void;
  };
};
const pasteTargets = new WeakMap<EditableField, PasteTarget>();

export function fieldHistoryOption(field: EditableField) {
  const history = pasteTargets.get(field)?.history;
  if (!history) return;
  const focused = document.activeElement === field && !field.readOnly && activeEditor(field);
  return {
    undo: focused && history.available(false),
    redo: focused && history.available(true),
    undoShortcut: history.undoShortcut,
    redoShortcut: history.redoShortcut,
  };
}

export function applyFieldHistory(field: EditableField, redo: boolean) {
  const history = pasteTargets.get(field)?.history;
  if (history && document.activeElement === field && !field.readOnly &&
      activeEditor(field) && history.available(redo)) history.apply(redo);
}

// Undo belongs to the document. WebKit can even group edits in two
// different fields in a single step. Only offer native history while this
// editor owns the entire chain. No values are captured here.
const nativeEdits = new WeakMap<HTMLTextAreaElement, 'clean' | 'owned' | 'mixed'>();

export function trackNativeEdits(field: HTMLTextAreaElement) {
  const doc = field.ownerDocument;
  function observe(event: Event) {
    if (!event.isTrusted || !(event.target instanceof Element)) return;
    if (event.target !== field) {
      if (isTextField(event.target) || (event.target instanceof HTMLElement && event.target.isContentEditable)) {
        nativeEdits.set(field, 'mixed');
      }
      return;
    }
    if (!nativeEdits.has(field) && event.type === 'beforeinput' && doc.activeElement === field) {
      try {
        if (!doc.queryCommandEnabled('undo') && !doc.queryCommandEnabled('redo')) nativeEdits.set(field, 'clean');
      } catch { /* Use local steps if the WebView cannot prove an empty history. */ }
    }
    if (event.type !== 'input') return;
    const prior = nativeEdits.get(field);
    nativeEdits.set(field, prior && prior !== 'mixed' && doc.activeElement === field ? 'owned' : 'mixed');
  }
  doc.addEventListener('beforeinput', observe, true);
  doc.addEventListener('input', observe, true);
  return () => {
    doc.removeEventListener('beforeinput', observe, true);
    doc.removeEventListener('input', observe, true);
    nativeEdits.delete(field);
  };
}

export function mixedEditHistory(field: HTMLTextAreaElement) {
  const state = nativeEdits.get(field);
  if (state) return state === 'mixed';
  // A newly mounted composer might not have received any events yet,
  // while the page can still undo another field.
  const doc = field.ownerDocument;
  if (doc.activeElement !== field || typeof doc.queryCommandEnabled !== 'function') return false;
  try { return doc.queryCommandEnabled('undo') || doc.queryCommandEnabled('redo'); }
  catch { return true; }
}

export function nativeEditAvailable(field: HTMLTextAreaElement, redo: boolean) {
  const doc = field.ownerDocument;
  if (nativeEdits.get(field) !== 'owned' || doc.activeElement !== field ||
      typeof doc.execCommand !== 'function' || !doc.hasFocus()) return false;
  try { return doc.queryCommandEnabled(redo ? 'redo' : 'undo'); }
  catch { return false; }
}

export function plainPasteOption(field: EditableField) {
  const plain = pasteTargets.get(field)?.plain;
  return plain && { enabled: plain.current(), shortcut: plain.shortcut };
}

function fieldOwnerCheck(field: EditableField): () => boolean {
  const original = pasteTargets.get(field);
  const revision = original?.revision?.();
  return () => {
    const latest = pasteTargets.get(field);
    return latest?.owner === original?.owner && latest?.revision?.() === revision;
  };
}

export function bindFieldPaste(field: EditableField, target: PasteTarget) {
  pasteTargets.set(field, target);
  return () => { if (pasteTargets.get(field) === target) pasteTargets.delete(field); };
}

export function handleFieldPaste(
  field: EditableField, text: string, range: TextRange, transfer: DataTransfer | null,
) {
  return pasteTargets.get(field)?.handle?.(text, range, transfer) ?? false;
}

/**
 * Paste `cachedText` (when already read) or the live clipboard at `[start,end)`.
 * When the async Clipboard API is unavailable, tries the native `paste`
 * command after focusing the field; never fakes an insertion. `'empty'` means
 * the clipboard was readable but empty, `'failed'` means it could not be read.
 */
export async function pasteIntoField(
  el: EditableField,
  range: TextRange,
  cachedText: string | null = null,
  origin?: { current: () => boolean; release: () => void; plain?: boolean },
): Promise<PasteOutcome> {
  if (!activeEditor(el) || el.readOnly || (origin && !origin.current())) return 'failed';
  const plain = origin?.plain ? pasteTargets.get(el)?.plain : undefined;
  if (origin?.plain && !plain?.current()) return 'failed';
  const sameOwner = fieldOwnerCheck(el);
  const { value, type, selectionStart, selectionEnd } = el;
  const current = () => activeEditor(el) && !el.readOnly && type === el.type &&
    sameOwner() && el.value === value &&
    el.selectionStart === selectionStart && el.selectionEnd === selectionEnd &&
    (!plain || (plain.current() && !!pasteTargets.get(el)?.plain?.current())) &&
    (!origin || origin.current());
  const text = cachedText ?? await readClipboardText(current);
  if (!current()) return 'failed';
  if (text === '') return 'empty';
  // Native paste may stage files. Never fall back to it for plain text.
  if (plain && text === null) return 'failed';
  // A focus handler can change the owner, edit the draft, or move focus
  // away. Check it before touching the text or issuing a native command.
  origin?.release();
  el.focus({ preventScroll: true });
  if (document.activeElement !== el || !current()) return 'failed';
  if (text !== null) {
    if (plain) {
      plain.insert(text, range);
      return 'ok';
    }
    if (handleFieldPaste(el, text, range, null)) return 'ok';
    insertFieldText(el, range, text);
    return 'ok';
  }
  // Fallback for WebViews that expose the native paste command to a user
  // gesture: focus the field, restore the selection, run `paste`, and only
  // report success when the field value actually changed.
  const before = el.value;
  focusFieldRange(el, range);
  try {
    if (typeof document.execCommand === 'function' && document.execCommand('paste')) {
      if (el.value !== before) return 'ok';
    }
  } catch {
    // blocked — report the failure honestly below
  }
  return 'failed';
}

/** The keydown owns just this focused selection. Do not return to it after
 * an intervening click, key, edit, input method, dialog or window change. */
export async function pastePlainShortcut(field: HTMLTextAreaElement): Promise<PasteOutcome | undefined> {
  const plain = pasteTargets.get(field)?.plain;
  if (!plain?.shortcut || !plain.current()) return;
  const range = { start: field.selectionStart, end: field.selectionEnd };
  const selected = fieldSelectionCheck(field, range);
  const pending = new AbortController();
  const release = () => pending.abort();
  let cancelled = false;
  const cancel = () => { cancelled = true; release(); };
  const options = { signal: pending.signal, capture: true };
  const current = () => !cancelled && document.activeElement === field &&
    selected() && plain.current() && !document.querySelector('[role="menu"],[aria-modal="true"]');
  if (!current()) return;
  for (const event of ['pointerdown', 'input', 'compositionstart', 'visibilitychange']) {
    document.addEventListener(event, cancel, options);
  }
  // A WebView may repeat the same key while its native clipboard read is
  // still pending. Keep the first gesture and reject any second edit.
  document.addEventListener('keydown', event => {
    if (!event.repeat || event.code !== 'KeyV') cancel();
  }, options);
  let released = false;
  document.addEventListener('keyup', () => { released = true; }, options);
  document.addEventListener('paste', event => {
    if (released || event.target !== field) return cancel();
    event.preventDefault();
    event.stopPropagation();
  }, options);
  field.addEventListener('blur', cancel, options);
  window.addEventListener('blur', cancel, options);
  try {
    const outcome = await pasteIntoField(field, range, null, { current, plain: true, release });
    return outcome === 'ok' || current() ? outcome : undefined;
  } finally {
    release();
  }
}

// ---------------------------------------------------------------------------
// Context-menu target discovery (shared by the global fallback handler)
// ---------------------------------------------------------------------------

/** True inside the T28 terminal panel — its own context menu is preserved. */
export function isTerminalTarget(target: EventTarget | null): boolean {
  return (
    target instanceof Element && Boolean(target.closest('.terminal-panel, .xterm'))
  );
}

/** Elements with their own bespoke context menu (menu rows, popups, dialogs). */
export function isOwnMenuSurface(target: Element): boolean {
  return Boolean(
    target.closest(
      '.project-menu, .context-menu, .top-tabs-menu, .composer-popup, .composer-access-menu, .dropdown-menu, .palette-panel, .plus-menu',
    ),
  );
}

export interface ExternalLink {
  href: string;
  anchor: HTMLAnchorElement;
}

/** Nearest external `<a href>` (https/http/mailto only) for a right-click target. */
export function findExternalLink(target: EventTarget | null): ExternalLink | null {
  if (!(target instanceof Element)) return null;
  const node = target.closest('a[href]');
  if (!(node instanceof HTMLAnchorElement)) return null;
  const raw = node.getAttribute('href') ?? '';
  if (!/^(https?:|mailto:)/i.test(raw)) return null;
  let href = raw;
  try {
    href = new URL(raw, window.location.href).href;
  } catch {
    // keep the raw attribute
  }
  return { href, anchor: node };
}

/** Text of the code block under the pointer (`.md-code` or any `<pre>`). */
export function findCodeBlockText(target: EventTarget | null): string {
  if (!(target instanceof Element)) return '';
  const block = target.closest('.md-code, pre');
  if (!block) return '';
  const code = block.querySelector('code');
  return (code?.textContent ?? block.textContent ?? '').replace(/\n+$/, '');
}

/** Select a DOM element's text contents (used by message Select all). */
export function selectElementText(el: Element, endpoints: 'contents' | 'text' = 'contents'): boolean {
  if (typeof window === 'undefined' || typeof window.getSelection !== 'function') return false;
  const selection = window.getSelection();
  if (!selection) return false;
  try {
    const range = document.createRange();
    range.selectNodeContents(el);
    if (endpoints === 'text') {
      // WebKit includes the newline after a block in a rendered selection
      // even when Range.toString() ends at the last character of a prompt.
      let first: Node = el;
      let last: Node = el;
      while (first.firstChild) first = first.firstChild;
      while (last.lastChild) last = last.lastChild;
      if (first instanceof Text) range.setStart(first, 0);
      if (last instanceof Text) range.setEnd(last, last.length);
    }
    selection.removeAllRanges();
    selection.addRange(range);
    return true;
  } catch {
    return false;
  }
}

/** Select the transcript text (or the page) for the generic Select all. */
export function selectPageText(): boolean {
  if (typeof document === 'undefined') return false;
  const scope = document.querySelector('.transcript-content') ?? document.body;
  if (selectElementText(scope)) return true;
  try {
    return typeof document.execCommand === 'function' && document.execCommand('selectAll');
  } catch {
    return false;
  }
}

/** Composer fallback for focus restoration when the trigger is not focusable. */
export function composerFallback(): HTMLElement | null {
  if (typeof document === 'undefined') return null;
  const el = document.querySelector<HTMLElement>('.composer-input');
  return el && el.isConnected ? el : null;
}

/** Keyboard-triggered context menu coordinates (Shift+F10 / ContextMenu key). */
export function pointFromElement(el: Element): { x: number; y: number } {
  const rect = el.getBoundingClientRect();
  return { x: Math.round(rect.left + 16), y: Math.round(rect.bottom) };
}
