import {
  Fragment, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState,
  type ClipboardEvent, type DragEvent, type RefObject,
} from 'react';
import { ArrowDown, ArrowUp, ArrowUpRight, MessagesSquare, Search, X } from 'lucide-react';
import { chatWindowControl, chatWindowPrompt, type ChatWindowMessage, type ChatWindowSnapshot } from '../contract';
import {
  chatCommandText, chatMatches, chatPromptError, chatTransferHasFiles, FIND_LIMIT, QUERY_LIMIT,
  sameChatTranscript, watchChatWindow,
  type ChatIdentity, type ChatMatch,
} from '../lib/chatWindow';
import { captureChatWindowAnchor } from '../lib/chatWindowAnchor';
import { setupCommand } from '../lib/secretCommands';
import { backgroundReport } from '../lib/backgroundReport';
import { loadedLabel, moveChatWindowFocus, prepareLatestJump, transcriptShortcuts } from '../lib/transcript';
import { CaptionButtons, isWindowsPlatform } from './WindowControls';
import { FindPositionInput } from './FindPositionInput';
import { useChatMessageNav } from './ChatMessageNav';
import { useChatWindowClose, type CloseRequests } from './ChatWindowClose';
import { nextInterfaceZoom, useWheelZoom } from '../lib/wheelZoom';
import { watchVisibility, windowVisible } from '../lib/visibility';
import type { ZoomPercent } from '../lib/preferences';

type Control = Parameters<typeof chatWindowControl>[0];

function metadata(text: string) {
  return text.replace(/[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/gu, ' ').trim();
}

/** The child has no window plugin permission. Only the host knows which
 * window to operate on. User text is never used as a system window title. */
function TitleBar({ title, onError }: { title: string; onError: () => void }) {
  const windows = isWindowsPlatform();
  const [maximized, setMaximized] = useState(false);
  const revision = useRef(0);
  const control = useCallback(async (command: Control) => {
    const reading = command === 'isMaximized' || command === 'toggleMaximize';
    const key = reading ? ++revision.current : null;
    try {
      const next = await chatWindowControl(command);
      if (key === revision.current) {
        document.documentElement.classList.toggle('is-maximized', next);
        setMaximized(next);
      }
    } catch {
      if (!reading || key === revision.current) onError();
    }
  }, [onError]);

  useEffect(() => {
    const resize = () => void control('isMaximized');
    const close = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey || event.shiftKey ||
          event.metaKey === event.ctrlKey || event.key.toLowerCase() !== 'w') return;
      event.preventDefault();
      if (!event.repeat) void control('close');
    };
    window.addEventListener('keydown', close);
    if (windows) {
      window.addEventListener('resize', resize);
      const initial = revision.current;
      queueMicrotask(() => { if (revision.current === initial) resize(); });
    }
    return () => {
      revision.current++;
      window.removeEventListener('keydown', close);
      window.removeEventListener('resize', resize);
    };
  }, [windows, control]);

  return (
    <header className={'display-titlebar' + (windows ? ' windows-captions-layer' : '')}
      onMouseDown={event => {
        if (event.target instanceof Element && event.target.closest('.caption-close') &&
            document.activeElement instanceof HTMLTextAreaElement) event.preventDefault();
      }}>
      <h1 onPointerDown={(event) => {
        if (event.isPrimary && event.button === 0) {
          event.preventDefault();
          void control('drag');
        }
      }}><bdi>{title || 'Chat'}</bdi></h1>
      {windows && <CaptionButtons maximized={maximized} onClose={() => void control('close')}
        onToggle={() => void control('toggleMaximize')} onMinimize={() => void control('minimize')} />}
    </header>
  );
}

function MessageText({ message, marks, selected }: {
  message: ChatWindowMessage;
  marks?: ChatMatch[];
  selected: number;
}) {
  if (!marks?.length) return message.text;
  return (
    <>
      {marks.map((hit, i) => (
        <Fragment key={hit.start}>
          {message.text.slice(marks[i - 1]?.end ?? 0, hit.start)}
          <mark aria-current={hit.index === selected ? 'true' : undefined}>
            {message.text.slice(hit.start, hit.end)}
          </mark>
        </Fragment>
      ))}
      {message.text.slice(marks.at(-1)?.end)}
    </>
  );
}

// F6 and Ctrl+L deliberately focus without scrolling the transcript. If
// the display is too short even for the compact controls, expose only
// their surrounding section below the fixed native title bar.
function revealChatControl() {
  const active = document.activeElement;
  const section = active?.closest<HTMLElement>(
    '.chat-window-tools, .chat-window-find, .chat-window-log, .chat-window-prompt',
  );
  const root = section?.closest<HTMLElement>('.chat-window');
  if (!active || !section || !root || root.scrollHeight <= root.clientHeight ||
      active.closest('dialog, [inert]') || document.hidden) return;
  const top = root.querySelector('.display-titlebar')?.getBoundingClientRect().bottom;
  const bottom = root.getBoundingClientRect().bottom;
  if (top == null || bottom <= top) return;
  let area = section.getBoundingClientRect();
  if (area.height > bottom - top) area = active.getBoundingClientRect();
  const log = section.matches('.chat-window-find') ? root.querySelector('.chat-window-log') : null;
  const end = log?.getBoundingClientRect().bottom;
  const edge = end && end - area.top <= bottom - top ? end : area.bottom;
  if (area.top < top) root.scrollTop += Math.floor(area.top - top);
  else if (edge > bottom) root.scrollTop += Math.ceil(edge - bottom);
}

function Transcript({ data, showWorkbench, livePrompt, zoom, beforeZoom }: {
  data: ChatWindowSnapshot; showWorkbench: () => void; livePrompt: () => HTMLTextAreaElement | null;
  zoom: number;
  beforeZoom: RefObject<(() => void) | null>;
}) {
  const log = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const origin = useRef<HTMLTextAreaElement | null>(null);
  const composing = useRef(false);
  const follow = useRef(true);
  const anchor = useRef<ReturnType<typeof captureChatWindowAnchor>>(undefined);
  const reading = useRef<'match' | 'manual' | null>(null);
  const placed = useRef<{ top: number; width: number; height: number; content: number } | null>(null);
  const reveal = useRef(false);
  const [earlier, setEarlier] = useState(false);
  const [find, setFind] = useState(false);
  const navigation = useChatMessageNav(log, data, find, latest => {
    anchor.current = undefined;
    follow.current = latest;
    setEarlier(!latest);
    if (latest) scrollToLatest();
  });
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<ChatMatch>();
  const reports = useMemo(() => data.messages.map(message =>
    message.role === 'user' ? backgroundReport(message.text) : undefined), [data.messages]);
  const results = useMemo(() => chatMatches(data.messages, query), [data.messages, query]);
  const { total, limited } = results;
  const { grouped, index, match, stale } = useMemo(
    () => selected ? results.near(selected) : results, [results, selected],
  );
  const jumpOwner = useMemo(() => Symbol(), [results, index]);
  const model = metadata(data.model_id);
  const mode = data.mode === 'plan' ? 'Plan' : data.mode === 'explore' ? 'Explore' : 'Build';
  const route = [data.agent, model, mode].filter(Boolean).join(' · ');

  function scrollToLatest() {
    const target = log.current;
    if (!target || !follow.current) return;
    anchor.current = undefined;
    target.scrollTop = target.scrollHeight;
    setEarlier(false);
  }

  function keepReading() {
    if (anchor.current?.()) return true;
    anchor.current = undefined;
    return false;
  }

  function scrolled() {
    const target = log.current;
    if (!target || keepReading()) return;
    // Assistive scrolling need not produce a wheel, pointer or key event.
    // Exclude delayed notifications from our own placement and reflow.
    const last = placed.current;
    if (last && last.width === target.clientWidth && last.height === target.clientHeight &&
        last.content === target.scrollHeight && Math.abs(target.scrollTop - last.top) > 1) manualScroll();
    const prompt = navigation.atPrompt();
    const away = prompt || target.scrollHeight - target.scrollTop - target.clientHeight > 36;
    if (away && !prompt && reading.current !== 'match') anchor.current = captureChatWindowAnchor(target);
    follow.current = !away;
    setEarlier(away);
  }

  // A wheel or assistive scroll can move the pane before its scroll event.
  // Adopt that movement in the original geometry before changing the zoom.
  useImperativeHandle(beforeZoom, () => scrolled);

  function manualScroll(towardLatest = false) {
    // A reader can deliberately reach the end while the enlarged pane
    // already fits everything. No native scroll will arrive in that case.
    const pane = log.current;
    if (towardLatest && anchor.current && pane && pane.scrollHeight - pane.scrollTop - pane.clientHeight <= 1) {
      follow.current = true;
      setEarlier(false);
    }
    anchor.current = undefined;
    navigation.clear();
    placed.current = null;
    if (reading.current) reading.current = 'manual';
  }

  // The active match can be near the bottom of the log. Growing a reply
  // or resizing the window must not switch it back to following the tail.
  // A reader scrolling away takes precedence until another explicit jump.
  function place(force = false) {
    if (keepReading()) return;
    if (!reading.current) return scrollToLatest();
    if (reading.current === 'manual') return scrolled();
    const pane = log.current;
    const hit = pane?.querySelector<HTMLElement>('mark[aria-current="true"]');
    if (!pane?.isConnected || !hit) return;
    const frame = pane.getBoundingClientRect();
    const bounds = hit.getClientRects()[0] ?? hit.getBoundingClientRect();
    if (frame.height && pane.clientHeight && (force || bounds.top < frame.top || bounds.bottom > frame.bottom)) {
      const scale = frame.height / pane.clientHeight;
      pane.scrollTop += (bounds.top + bounds.height / 2 - frame.top - frame.height / 2) / scale;
    }
    placed.current = { top: pane.scrollTop, width: pane.clientWidth, height: pane.clientHeight, content: pane.scrollHeight };
    scrolled();
  }

  function activeDraft() {
    const active = document.activeElement;
    return active instanceof HTMLTextAreaElement && active.closest('.chat-window-prompt') &&
      log.current?.closest('.chat-window')?.contains(active) ? active : null;
  }

  function beginSearch() {
    navigation.clear();
    const draft = activeDraft();
    if (!find || draft) origin.current = draft;
    setFind(true);
    field.current?.focus();
    field.current?.select();
    if (field.current) revealChatControl();
  }

  function closeSearch(restore = true) {
    const draft = origin.current;
    origin.current = null;
    composing.current = false;
    reading.current = null;
    reveal.current = false;
    setFind(false);
    setQuery('');
    setSelected(undefined);
    const active = document.activeElement;
    if (active && active !== document.body && !active.closest('.chat-window-find')) return;
    if (restore && draft?.isConnected && log.current?.closest('.chat-window')?.contains(draft)) {
      const { selectionStart, selectionEnd, selectionDirection } = draft;
      draft.focus({ preventScroll: true });
      draft.setSelectionRange(selectionStart, selectionEnd, selectionDirection);
    } else {
      log.current?.focus({ preventScroll: true });
    }
    revealChatControl();
  }

  function step(direction: 1 | -1) {
    if (!total) return;
    reveal.current = true;
    setSelected((previous) => results.step(previous, direction));
    field.current?.focus({ preventScroll: true });
    revealChatControl();
  }

  function jump(target: number) {
    const next = results.at(target);
    if (!next || !log.current?.isConnected) return false;
    reveal.current = true;
    setSelected(next);
    return true;
  }

  useLayoutEffect(() => {
    if (!find) return;
    field.current?.focus();
    revealChatControl();
  }, [find]);

  useLayoutEffect(() => {
    const requested = reveal.current;
    reveal.current = false;
    // Anchor even the first automatic result by message and source offsets.
    // A newly inserted earlier row must not silently replace that selection.
    if (stale || (!selected && match)) setSelected(match);
    if (!match) {
      reading.current = null;
      placed.current = null;
    } else if (requested || !reading.current) {
      anchor.current = undefined;
      reading.current = 'match';
    }
    // Local zoom can deliver a reflow scroll before ResizeObserver.
    // Place the existing destination while its reader still owns it.
    place(requested);
  }, [data, find, match, selected, stale, zoom]);

  useEffect(() => {
    const reflow = () => { if (!navigation.atPrompt()) place(); };
    window.addEventListener('resize', reflow);
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(reflow);
    if (log.current) observer?.observe(log.current);
    return () => {
      window.removeEventListener('resize', reflow);
      observer?.disconnect();
    };
  }, []);

  useEffect(() => {
    function key(event: KeyboardEvent) {
      if (navigation.handleKey(event)) return;
      if (event.defaultPrevented || event.isComposing || composing.current || event.keyCode === 229 ||
          event.altKey || event.getModifierState('AltGraph') || (event.metaKey && event.ctrlKey)) return;
      if (moveChatWindowFocus(event, log.current, field.current, livePrompt())) {
        revealChatControl();
        return;
      }
      const mod = event.metaKey || event.ctrlKey;
      const letter = event.key.toLowerCase();
      if (mod && !event.shiftKey && letter === 'f') {
        event.preventDefault();
        if (!event.repeat) beginSearch();
      } else if (!mod && event.key === 'Escape' && find) {
        event.preventDefault();
        if (!event.repeat) closeSearch();
      } else if ((mod && letter === 'g') || (!mod && event.key === 'F3') ||
          (!mod && find && event.target === field.current && event.key === 'Enter')) {
        event.preventDefault();
        if (find) step(event.shiftKey ? -1 : 1);
        else beginSearch();
      }
    }
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });

  return (
    <>
      <div className="chat-window-tools" style={{ zoom }}>
        <span className="chat-window-status" role="status" data-working={data.busy}>
          {data.busy ? 'Working' : data.send_token ? 'Ready' : 'Read only'}
        </span>
        <span className="chat-window-model" title={route}>
          {data.agent && <><bdi>{data.agent}</bdi> · </>}<bdi>{model}</bdi> · {mode}
        </span>
        {earlier && (
          <button type="button" className="button chat-window-latest"
            aria-label="Jump to latest" title="Jump to latest"
            onMouseDown={event => { if (event.button === 0 && activeDraft()) event.preventDefault(); }}
            onClick={event => {
              if (!prepareLatestJump(event.currentTarget, log.current)) return;
              navigation.clear();
              closeSearch(false);
              follow.current = true;
              scrollToLatest();
            }}>
            <ArrowDown size={14} aria-hidden /><span>Jump to latest</span>
          </button>
        )}
        <button type="button" className="find-button" onClick={beginSearch} title="Find in chat"
          aria-label="Find in chat" aria-keyshortcuts="Control+F Meta+F" aria-expanded={find}
          onMouseDown={(event) => { if (activeDraft()) event.preventDefault(); }}>
          <Search size={15} aria-hidden />
        </button>
        {navigation.button}
        <button className="button chat-window-workbench" type="button" onClick={showWorkbench}
          aria-label="Show workbench" title="Show workbench">
          <span>Show workbench</span><ArrowUpRight size={14} aria-hidden />
        </button>
      </div>
      {find && (
        <div role="search" className="chat-window-find" style={{ zoom }} aria-keyshortcuts={transcriptShortcuts()}>
          <Search className="find-bar-icon" size={15} aria-hidden />
          <input ref={field} className="find-input" aria-label="Find in chat" placeholder="Find in chat"
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onBlur={() => { composing.current = false; }}
            value={query} maxLength={QUERY_LIMIT} autoComplete="off" spellCheck={false} onChange={(event) => {
              reveal.current = true;
              setQuery(event.currentTarget.value);
              setSelected(undefined);
            }} />
          <FindPositionInput input={field} current={index} total={total} query={query}
            owner={jumpOwner} jump={jump}
            title={limited ? 'Highlighting ' + FIND_LIMIT + ' matches near the current result.' : undefined} />
          <button type="button" className="find-button" aria-label="Previous match" disabled={!total}
            onClick={() => step(-1)}><ArrowUp size={15} aria-hidden /></button>
          <button type="button" className="find-button" aria-label="Next match" disabled={!total}
            onClick={() => step(1)}><ArrowDown size={15} aria-hidden /></button>
          <button type="button" className="find-button" aria-label="Close find"
            onMouseDown={(event) => { if (activeDraft()) event.preventDefault(); }} onClick={() => closeSearch()}>
            <X size={15} aria-hidden />
          </button>
        </div>
      )}
      <div className="chat-window-log" style={{ zoom }} role="region" aria-label="Chat transcript" ref={log}
        tabIndex={0} aria-keyshortcuts={[transcriptShortcuts(), navigation.shortcuts].filter(Boolean).join(' ')}
        onScroll={scrolled} onBlur={navigation.releaseFocus}
        onPointerDown={() => manualScroll()}
        onWheel={event => { if (!event.ctrlKey && event.deltaY) manualScroll(event.deltaY > 0); }}
        onKeyDown={event => {
          if (['Home', 'ArrowUp', 'PageUp'].includes(event.key)) manualScroll();
          if (['End', 'ArrowDown', 'PageDown', ' '].includes(event.key)) manualScroll(event.key !== ' ' || !event.shiftKey);
        }}>
        <div className="chat-window-column">
          {data.truncated && <p className="chat-window-note">Earlier messages are available in the workbench.</p>}
          {!data.messages.length && (
            <div className="chat-window-empty">
              <MessagesSquare size={24} aria-hidden />
              <strong>{data.busy ? 'Waiting for a reply' : 'No messages yet'}</strong>
              <span>New messages from the workbench will appear here.</span>
            </div>
          )}
          {data.messages.map((message, position) => reports[position] ? (
            <article className="chat-window-message turn-background-report" key={message.id}
              aria-label={loadedLabel('Message', position + 1, data.messages.length)}>
              <h2>Background report</h2>
              {reports[position].label}
            </article>
          ) : (
            <article className="chat-window-message" key={message.id} data-role={message.role}
              data-prompt-turn={navigation.ids.has(message.id) || undefined}
              data-turn-id={navigation.ids.has(message.id) ? message.id : undefined}
              tabIndex={navigation.ids.has(message.id) ? -1 : undefined}
              aria-current={message.id === navigation.selected || undefined}
              aria-label={loadedLabel('Message', position + 1, data.messages.length)}>
              <h2>{message.role === 'user' ? 'You' : 'Assistant'}</h2>
              <div className="chat-window-text">
                <MessageText message={message} marks={grouped.get(message.id)} selected={index} />
              </div>
              {message.clipped && <p className="chat-window-note">Full message available in the workbench.</p>}
            </article>
          ))}
        </div>
      </div>
      {navigation.overlay}
    </>
  );
}

/** Keep a single textarea mounted through streaming, failed reads and
 * reconnection. No workbench draft, history, attachment or command services. */
function ChatPrompt({ data, refreshing, send, closeRequests, onError, field, zoom }: {
  data: ChatWindowSnapshot | null | undefined;
  zoom: number;
  refreshing: boolean;
  send: (token: string, text: string) => Promise<boolean>;
  closeRequests: CloseRequests;
  onError: () => void;
  field: RefObject<HTMLTextAreaElement | null>;
}) {
  const composing = useRef(false);
  const submitting = useRef(false);
  const pressed = useRef<string | null>(null);
  const typing = useRef<'opening' | 'send' | 'return' | null>('opening');
  const [draft, setDraft] = useState('');
  const [draftToken, setDraftToken] = useState<string>();
  const [fileNotice, setFileNotice] = useState<string>();
  const [sending, setSending] = useState(false);
  const [failed, setFailed] = useState(false);
  const token = data?.send_token;
  const issue = useMemo(() => chatPromptError(draft), [draft]);
  const close = useChatWindowClose(closeRequests, field, draft, composing, submitting, onError);
  // A restored chat may keep its token. Retire a press synchronously,
  // even when React batches suspension and recovery into one render.
  useLayoutEffect(() => watchVisibility(() => { pressed.current = null; }), []);
  useLayoutEffect(() => {
    const input = field.current;
    if (!input) {
      // Removing the empty field can end an IME session without compositionend.
      composing.current = false;
      return;
    }
    const grow = () => {
      input.style.height = 'auto';
      input.style.height = input.scrollHeight + 'px';
    };
    grow();
    window.addEventListener('resize', grow);
    return () => window.removeEventListener('resize', grow);
  }, [draft, !!token, zoom]);

  // The editor can disappear while a turn runs. Offer typing once on
  // opening or when that same editor's focused send removed it. A reader,
  // failed refresh or interaction while waiting gives up the offer.
  useLayoutEffect(() => {
    if (!typing.current || sending || data === undefined) return;
    const input = field.current;
    if (typing.current !== 'opening' && !input && data && (data.busy || refreshing)) {
      typing.current = 'return';
      return;
    }
    if (token && refreshing) return;
    const request = typing.current;
    typing.current = null;
    if (request === 'send' || !token || !input?.isConnected || input.readOnly || input.value ||
        composing.current || close.blocked() || document.hidden || !document.hasFocus() ||
        document.activeElement !== document.body || document.getSelection()?.isCollapsed === false ||
        document.querySelector('dialog[open], [aria-modal="true"], .chat-window-find, .chat-window-latest')) return;
    input.focus({ preventScroll: true });
  });

  useLayoutEffect(() => {
    if (!typing.current) return;
    const cancel = () => { typing.current = null; };
    const actions = ['keydown', 'pointerdown', 'wheel', 'focusin', 'paste', 'compositionstart', 'visibilitychange'];
    for (const name of actions) window.addEventListener(name, cancel, { capture: true, passive: true });
    window.addEventListener('blur', cancel);
    return () => {
      for (const name of actions) window.removeEventListener(name, cancel, true);
      window.removeEventListener('blur', cancel);
    };
  }, [sending, token]);

  if (!token && !draft && !sending) return close.dialog;
  const disabled = !token || refreshing || sending || !!issue || !draft.trim() || close.closing;

  function rejectFiles(event: ClipboardEvent | DragEvent) {
    const transfer = 'clipboardData' in event ? event.clipboardData : event.dataTransfer;
    if (!chatTransferHasFiles(transfer)) return;
    event.preventDefault();
    if (event.type !== 'dragover' && token && !sending && !close.blocked()) setFileNotice(token);
  }

  async function submit() {
    if (disabled || !token || close.blocked() || composing.current || submitting.current || field.current?.value !== draft) return;
    typing.current = document.activeElement === field.current && document.hasFocus() && !document.hidden
      ? 'send' : null;
    submitting.current = true;
    setSending(true);
    setFileNotice(undefined);
    setFailed(false);
    if (await send(token, draft)) {
      setDraft('');
      setDraftToken(undefined);
    } else {
      typing.current = null;
      setFailed(true);
    }
    submitting.current = false;
    setSending(false);
  }

  let note = '';
  if (issue) note = issue;
  else if (sending) note = 'Sending…';
  else if (!data) note = 'Reconnect to send this draft.';
  else if (data.busy) note = 'Wait for this turn to finish before sending.';
  else if (!token) note = 'Check this chat in the workbench to send.';
  else if (failed) note = 'Could not send. Check the chat before trying again.';
  else if (draft && draftToken !== token) note = 'Chat changed. Review your draft before sending.';
  else if (fileNotice === token) note = 'No files attached. Add files in the workbench.';
  else if (chatCommandText(draft)) note = 'Commands are sent as plain text. Run them in the workbench.';

  return (
    <section className="chat-window-prompt" style={{ zoom }} aria-label="Chat message"
      onPaste={rejectFiles} onDragOver={rejectFiles} onDrop={rejectFiles}>
      <div className="composer-card">
        <textarea className="composer-input" ref={field} value={draft} rows={2}
          aria-label="Message this chat" aria-describedby="chat-prompt-note chat-prompt-help"
          aria-keyshortcuts={token && !refreshing && !sending && !close.closing ? 'Control+L' : undefined}
          placeholder="Message this chat" readOnly={sending || !token || close.closing}
          autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
          onChange={(event) => {
            if (submitting.current || !close.edit() || !token) return;
            const text = event.currentTarget.value;
            const local = setupCommand(text);
            // No inline credentials or setup arguments in a window draft.
            setDraft(local && !local.bare ? '/' + local.action + ' ' : text);
            setDraftToken(token);
            setFileNotice(undefined);
            setFailed(false);
          }}
          onCompositionStart={() => { if (close.edit()) composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onKeyDown={(event) => {
            if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
              event.stopPropagation();
              return;
            }
            if (event.defaultPrevented || event.key !== 'Enter' || event.shiftKey) return;
            event.preventDefault();
            if (!event.repeat && !event.metaKey && !event.ctrlKey && !event.altKey) void submit();
          }} />
        <span id="chat-prompt-note" role="status" data-error={!!issue || failed}>{note}</span>
        <div className="chat-window-prompt-tools">
          <span id="chat-prompt-help">Plain text · Draft expires on close · Approve in workbench</span>
          <button className="button" type="button" disabled={disabled} title="Enter to send, Shift+Enter for a new line"
            aria-keyshortcuts="Enter"
            onPointerDown={() => { pressed.current = token ?? null; }}
            onMouseDown={(event) => { if (document.activeElement === field.current) event.preventDefault(); }}
            onClick={(event) => {
              if (!event.detail || pressed.current === token) void submit();
              pressed.current = null;
            }}>
            Send<ArrowUp size={14} aria-hidden />
          </button>
        </div>
      </div>
      {close.dialog}
    </section>
  );
}

export function ChatWindow() {
  const identity = useRef<ChatIdentity | null>(null);
  const prompt = useRef<HTMLTextAreaElement>(null);
  const closeRequests = useRef<((request: string) => void) | null>(null);
  const [attempt, retry] = useState(0);
  const [data, setData] = useState<ChatWindowSnapshot | null>();
  // Chat windows have no preferences bridge. Keep their zoom local and
  // leave the native caption geometry outside the scaled area.
  const [zoom, setZoom] = useState<ZoomPercent>(100);
  const beforeZoom = useRef<(() => void) | null>(null);
  useWheelZoom(direction => {
    beforeZoom.current?.();
    setZoom(current => nextInterfaceZoom(current, direction));
  }, { enabled: !!data, keyboard: true });
  const [controlError, setControlError] = useState(false);
  const onError = useCallback(() => setControlError(true), []);

  const watcher = useRef<ReturnType<typeof watchChatWindow> | null>(null);
  const ready = useRef<string | null>(null);
  const accepted = useRef<string | null>(null);
  const [refreshing, setRefreshing] = useState(true);

  // Jump and the unsent-draft dialog are portals outside the chat root.
  // Share only this window's scale with their panels, keeping the caption
  // and fixed backdrops in viewport coordinates.
  useLayoutEffect(() => {
    const property = '--chat-window-panel-zoom';
    const style = document.body.style;
    const previous = style.getPropertyValue(property);
    const priority = style.getPropertyPriority(property);
    const scale = String(zoom / 100);
    style.setProperty(property, scale);
    return () => {
      if (style.getPropertyValue(property) === scale && !style.getPropertyPriority(property)) {
        style.setProperty(property, previous, priority);
      }
    };
  }, [zoom]);

  // A failed response may have left a pending native challenge. Replace
  // that subscription without unmounting or replaying the local draft.
  function failedClose() {
    ready.current = null;
    setRefreshing(true);
    setControlError(true);
    retry(previous => previous + 1);
  }

  useEffect(() => {
    const live = watchChatWindow(identity, (result, fresh) => {
      const next = result?.send_token && result.send_token === accepted.current
        ? { ...result, send_token: null } : result;
      ready.current = fresh ? next?.send_token ?? null : null;
      // A replay of our own consumed token cannot establish a reader or a new prompt.
      setRefreshing(!fresh || next !== result);
      setData(previous => previous && next && sameChatTranscript(previous, next)
        ? { ...next, messages: previous.messages } : next);
    }, () => {
      ready.current = null;
      setRefreshing(true);
    }, request => closeRequests.current?.(request));
    watcher.current = live;
    return () => {
      ready.current = null;
      watcher.current = null;
      live.stop();
    };
  }, [attempt]);

  async function send(token: string, text: string) {
    // Reserve the exact displayed route synchronously. Never retry a failed
    // request automatically or substitute a newer token for a stale click.
    if (token !== ready.current || !windowVisible()) return false;
    ready.current = null;
    try {
      await chatWindowPrompt(token, text);
      accepted.current = token;
      return true;
    } catch {
      return false;
    } finally {
      watcher.current?.refresh();
    }
  }

  function showWorkbench() {
    setControlError(false);
    void chatWindowControl('workbench').catch(onError);
  }

  return (
    <main className="chat-window" aria-label="Chat">
      <TitleBar title={data ? metadata(data.title) || 'Untitled chat' : 'Chat'} onError={onError} />
      {controlError && (
        <div className="display-settings-error" role="alert">
          Could not control this window. Try again or use the system window menu.
          <button type="button" className="button" onClick={() => setControlError(false)}>Dismiss</button>
        </div>
      )}
      {data ? <Transcript data={data} showWorkbench={showWorkbench} zoom={zoom / 100} beforeZoom={beforeZoom}
        livePrompt={() => data.send_token && data.send_token === ready.current ? prompt.current : null} /> : data === undefined ? (
        <div className="chat-window-empty" role="status">Opening chat…</div>
      ) : (
        <div className="chat-window-empty" role="alert">
          <MessagesSquare size={24} aria-hidden />
          <strong>Chat unavailable</strong>
          <span>Retry the connection or check the chat in the workbench.</span>
          <div>
            <button type="button" className="button" onClick={() => {
              setData(undefined);
              retry((previous) => previous + 1);
            }}>Retry connection</button>
            <button type="button" className="button" onClick={showWorkbench}>Show workbench</button>
          </div>
        </div>
      )}
      <ChatPrompt data={data} refreshing={refreshing} send={send} field={prompt} zoom={zoom / 100}
        closeRequests={closeRequests} onError={failedClose} />
    </main>
  );
}
