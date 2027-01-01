import { useLayoutEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { List } from 'lucide-react';
import type { ChatWindowMessage, ChatWindowSnapshot } from '../contract';
import type { PromptRow } from '../lib/messageNav';
import { adjacentPrompt, scrollToPrompt, type PromptCursor } from '../lib/messageNavTargets';
import { loadedLabel } from '../lib/transcript';
import { startsBackgroundReport } from '../lib/backgroundReport';
import type { MessageNav } from './MessageNav';

type Prompts = readonly ChatWindowMessage[];
interface FocusedPrompt {
  article: HTMLElement;
  source: ChatWindowMessage;
  width: number;
  height: number;
}
interface Picker {
  source: Prompts;
  anchor: HTMLElement;
  view: typeof MessageNav | 'loading' | 'failed';
}

function samePrompts(previous: Prompts, next: Prompts) {
  return previous.length === next.length && previous.every((row, i) =>
    row.id === next[i].id && row.clipped === next[i].clipped && row.text === next[i].text);
}

const overlays = '[aria-modal="true"], [role="alertdialog"], [role="menu"], dialog[open]';
const inactive = '[hidden], [inert], [aria-hidden="true"]';

function displays(node: HTMLElement, message: ChatWindowMessage) {
  const text = node.querySelector<HTMLElement>('.chat-window-text');
  return node.dataset.turnId === message.id && !!text && !text.closest(inactive) &&
    text.textContent === message.text && (!text.checkVisibility || text.checkVisibility({ checkVisibilityCSS: true }));
}

function resizeFocusedPrompt(pane: HTMLElement, position: PromptCursor, target: FocusedPrompt, visible: Prompts) {
  const { article, source } = target;
  if (!pane.isConnected || document.hidden || !document.hasFocus() || document.activeElement !== article ||
      article.parentElement?.parentElement !== pane ||
      !article.matches('article[data-role="user"][data-prompt-turn][aria-current="true"]') ||
      document.querySelector(overlays) || document.getSelection()?.isCollapsed === false ||
      !visible.includes(source) || source.id !== position.turnId || !displays(article, source)) return false;
  const view = pane.getBoundingClientRect();
  const box = article.getBoundingClientRect();
  if (!view.height || !box.height) return false;
  if ((box.top < view.top || box.bottom > view.bottom) && !scrollToPrompt(pane, position.sessionId, position.turnId)) {
    return false;
  }
  position.scrollTop = pane.scrollTop;
  target.width = pane.clientWidth;
  target.height = pane.clientHeight;
  return true;
}

/** This window has no settings access. Match the workbench defaults only.
 * Keep international Ctrl+Alt character entry, selections and editing local. */
function shortcut(event: KeyboardEvent, mac: boolean) {
  if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.getModifierState('AltGraph') ||
      !(mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey)) return;
  if (event.shiftKey && !event.altKey && (event.code ? event.code === 'KeyJ' : event.key.toLowerCase() === 'j')) {
    return 'picker';
  }
  if (event.shiftKey || !event.altKey || (!mac && event.key !== '[' && event.key !== ']')) return;
  if (event.code ? event.code === 'BracketLeft' : event.key === '[') return -1;
  if (event.code ? event.code === 'BracketRight' : event.key === ']') return 1;
}

/** Only the loaded, validated user rows may supply a picker or a destination.
 * Stream notices replace assistant rows without invalidating a prompt choice. */
export function useChatMessageNav(
  log: RefObject<HTMLDivElement | null>, data: ChatWindowSnapshot, finding: boolean,
  onMove: (latest: boolean) => void,
) {
  const visible = useRef<Prompts>([]);
  const cursor = useRef<PromptCursor | null>(null);
  const focused = useRef<FocusedPrompt | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [picker, setPicker] = useState<Picker | null>(null);
  const [notice, setNotice] = useState('');
  const pending = useRef<{ picker: Picker; id?: string } | null>(null);
  const mac = /Mac/i.test(navigator.userAgent) || /Mac/i.test(navigator.platform);
  const prompts = useMemo(() => {
    const next = data.messages.filter(message =>
      message.role === 'user' && message.text.trim() && !startsBackgroundReport(message.text));
    return samePrompts(visible.current, next) ? visible.current : next;
  }, [data.messages]);
  const ids = useMemo(() => new Set(prompts.map(row => row.id)), [prompts]);
  const opened = picker && picker.source === prompts && !finding ? picker : null;
  const available = !finding && !!prompts.length;
  const rows = useMemo<PromptRow[]>(() => opened ? prompts.map((message, index) => ({
    turnId: message.id, number: index + 1, createdAt: null,
    label: message.text.trim().replace(/\s+/g, ' '),
  })) : [], [prompts, !!opened]);

  function releaseFocus() { focused.current = null; }
  function clear() {
    releaseFocus();
    if (cursor.current) {
      cursor.current = null;
      setSelected(null);
      setNotice('');
    }
  }
  function atPrompt() {
    const position = cursor.current;
    const pane = log.current;
    if (!position || !pane) return false;
    // A wide pane can clamp several prompts to the same bottom offset.
    // Scroll and resize can arrive in either order. Recheck the exact
    // focused article once per size before retiring a moved cursor.
    const target = focused.current;
    if (target && (target.width !== pane.clientWidth || target.height !== pane.clientHeight)) {
      if (resizeFocusedPrompt(pane, position, target, visible.current)) return true;
      releaseFocus();
    }
    if (Math.abs(position.scrollTop - pane.scrollTop) < 1) return true;
    clear();
    return false;
  }

  function move(id: string | null, focus: boolean) {
    const pane = log.current;
    if (!available || visible.current !== prompts || !pane?.isConnected || pane.closest(inactive) ||
        document.hidden || document.querySelector(overlays) || document.getSelection()?.isCollapsed === false) return;
    if (id === null) {
      clear();
      onMove(true);
      if (focus) pane.focus({ preventScroll: true });
      setNotice('Latest message');
      return;
    }
    const number = prompts.findIndex(prompt => prompt.id === id) + 1;
    if (!number) return;
    const article = pane.querySelector<HTMLElement>(':scope > .chat-window-column > article[data-role="user"][data-turn-id="' + id + '"]');
    if (!article || !displays(article, prompts[number - 1])) return;
    const next = scrollToPrompt(pane, data.session_id, id);
    if (!next) return;
    releaseFocus();
    cursor.current = next;
    onMove(false);
    setSelected(id);
    if (focus) {
      article.focus({ preventScroll: true });
      if (document.activeElement === article) {
        focused.current = { article, source: prompts[number - 1], width: pane.clientWidth, height: pane.clientHeight };
      }
    }
    setNotice(loadedLabel('Prompt', number, prompts.length));
  }

  function open() {
    const pane = log.current;
    if (!available || picker || !pane?.isConnected || pane.closest(inactive) ||
        document.hidden || document.querySelector(overlays)) return;
    const anchor = document.activeElement;
    if (!(anchor instanceof HTMLElement) || document.getSelection()?.isCollapsed === false) return;
    const nodes = pane.querySelectorAll<HTMLElement>(':scope > .chat-window-column > article[data-prompt-turn]');
    if (nodes.length !== prompts.length || prompts.some((row, i) => !displays(nodes[i], row))) return;
    const request: Picker = { source: prompts, anchor, view: 'loading' };
    setPicker(request);
    // Keep the picker, filtering and date formatting off the child entry path.
    void import('./MessageNav').then(({ MessageNav }) => {
      setPicker(current => current === request ? { ...request, view: MessageNav } : current);
    }, () => {
      setPicker(current => current === request ? { ...request, view: 'failed' } : current);
    });
  }

  function close(id?: string) {
    if (!opened) return;
    pending.current = { picker: opened, id };
    setPicker(null);
  }

  useLayoutEffect(() => {
    if (visible.current !== prompts) {
      visible.current = prompts;
      clear();
      setNotice('');
    }
    if (picker && !opened) setPicker(null);
  }, [prompts, picker, opened]);

  useLayoutEffect(() => {
    const shell = log.current?.closest<HTMLElement>('.chat-window');
    if (!opened || !shell) return;
    const previous = shell.inert;
    shell.inert = true;
    const abandon = () => {
      if (document.hidden || opened.view === 'loading') setPicker(null);
    };
    window.addEventListener('blur', abandon);
    document.addEventListener('visibilitychange', abandon);
    return () => {
      window.removeEventListener('blur', abandon);
      document.removeEventListener('visibilitychange', abandon);
      shell.inert = previous;
    };
  }, [opened]);

  useLayoutEffect(() => {
    if (picker || !pending.current) return;
    const request = pending.current;
    pending.current = null;
    const { anchor, source } = request.picker;
    if (source !== prompts || !available || document.hidden || document.querySelector(overlays) ||
        (document.activeElement !== document.body && document.activeElement !== anchor)) return;
    const editing = anchor instanceof HTMLTextAreaElement;
    if (request.id) move(request.id, !editing);
    if (!request.id || editing) {
      const target = anchor.isConnected && anchor !== document.body && !anchor.closest(inactive) ? anchor : log.current;
      target?.focus({ preventScroll: true });
    }
  }, [picker, prompts, available]);

  function handleKey(event: KeyboardEvent) {
    if (opened) {
      if (event.key === 'Escape' && typeof opened.view === 'string' && !event.isComposing && !event.repeat) {
        event.preventDefault();
        close();
      }
      if (!event.isComposing && !event.altKey && ((event.metaKey || event.ctrlKey) && /^(f|g)$/i.test(event.key) ||
          event.key === 'F3')) event.preventDefault();
      return true;
    }
    const action = shortcut(event, mac);
    const target = event.target;
    const pane = log.current;
    if (!action || !available || !pane || document.hidden || document.querySelector(overlays) ||
        !(target instanceof HTMLElement) || document.activeElement !== target ||
        (!pane.contains(target) && !target.closest('.chat-window-tools') && target !== document.body) ||
        target.closest(inactive + ', input, textarea, select, [contenteditable]') ||
        document.getSelection()?.isCollapsed === false) return false;
    event.preventDefault();
    if (event.repeat) return true;
    if (action === 'picker') open();
    else {
      const id = adjacentPrompt(pane, data.session_id, cursor.current, action);
      if (id !== undefined) move(id, true);
    }
    return true;
  }

  const View = opened?.view;
  const overlay = View && createPortal(typeof View === 'string' ? (
    <div className="palette-backdrop">
      <div className="palette-panel message-nav" role="dialog" aria-modal="true" aria-label="Jump to message">
        <div className="palette-search">
          <span role="status">{View === 'loading' ? 'Opening message picker…' : 'Could not open the message picker.'}</span>
          <button type="button" className="button" autoFocus onClick={() => close()}
            onKeyDown={event => { if (event.key === 'Tab') event.preventDefault(); }}>Cancel</button>
        </div>
      </div>
    </div>
  ) : <View rows={rows} loaded={{ partial: data.truncated || prompts.some(p => p.clipped) }}
    onDismiss={() => close()} onPick={close} />, document.body);

  return {
    handleKey, clear, releaseFocus, atPrompt, selected, overlay, ids,
    shortcuts: !available ? '' : mac ? 'Meta+Shift+J Meta+Alt+[ Meta+Alt+]' : 'Control+Shift+J Control+Alt+[ Control+Alt+]',
    button: (
      <>
        <button type="button" className="find-button" aria-label="Jump to message" aria-haspopup="dialog"
          aria-keyshortcuts={mac ? 'Meta+Shift+J' : 'Control+Shift+J'} aria-expanded={!!opened} disabled={!available}
          title={mac ? 'Jump to message (⌘⇧J) · Previous / next prompt (⌘⌥[ / ⌘⌥])'
            : 'Jump to message (Ctrl+Shift+J) · Previous / next prompt (Ctrl+Alt+[ / Ctrl+Alt+])'}
          onMouseDown={event => { if (document.activeElement instanceof HTMLTextAreaElement) event.preventDefault(); }}
          onClick={open}>
          <List size={15} aria-hidden />
        </button>
        <span className="sr-only" role="status" aria-live="polite">{notice}</span>
      </>
    ),
  };
}
