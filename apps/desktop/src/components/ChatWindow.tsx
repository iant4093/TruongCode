import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ArrowDown, ArrowUp, ArrowUpRight, MessagesSquare, Search, X } from 'lucide-react';
import { chatWindowControl, type ChatWindowMessage, type ChatWindowSnapshot } from '../contract';
import { chatMatches, QUERY_LIMIT, watchChatWindow, type ChatIdentity, type ChatMatch } from '../lib/chatWindow';
import { CaptionButtons, isWindowsPlatform } from './WindowControls';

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
      if (event.defaultPrevented || event.isComposing || event.altKey || event.shiftKey ||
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
    <header className={'display-titlebar' + (windows ? ' windows-captions-layer' : '')}>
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

function Transcript({ data, showWorkbench }: { data: ChatWindowSnapshot; showWorkbench: () => void }) {
  const log = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const follow = useRef(true);
  const [earlier, setEarlier] = useState(false);
  const [find, setFind] = useState(false);
  const [query, setQuery] = useState('');
  const [selected, setSelected] = useState<ChatMatch>();
  const results = useMemo(() => chatMatches(data.messages, query), [data.messages, query]);
  const { matches, grouped, limited } = results;
  const index = selected
    ? Math.max(0, matches.findIndex((hit) => hit.id === selected.id && hit.start === selected.start))
    : 0;
  const match = matches[index];
  const model = metadata(data.model_id);
  const mode = data.mode === 'plan' ? 'Plan' : data.mode === 'explore' ? 'Explore' : 'Build';

  function scrollToLatest() {
    const target = log.current;
    if (!target || !follow.current) return;
    target.scrollTop = target.scrollHeight;
    setEarlier(false);
  }

  function scrolled() {
    const target = log.current;
    if (!target) return;
    const away = target.scrollHeight - target.scrollTop - target.clientHeight > 36;
    follow.current = !away;
    setEarlier(away);
  }

  function beginSearch() {
    setFind(true);
    field.current?.focus();
    field.current?.select();
  }

  function closeSearch() {
    setFind(false);
    setQuery('');
    setSelected(undefined);
    log.current?.focus({ preventScroll: true });
  }

  function step(direction: number) {
    if (!matches.length) return;
    setSelected(matches[(index + direction + matches.length) % matches.length]);
    field.current?.focus({ preventScroll: true });
  }

  useLayoutEffect(() => {
    if (find) field.current?.focus();
  }, [find]);

  useLayoutEffect(() => {
    if (!match) scrollToLatest();
  }, [data, match, find]);

  useLayoutEffect(() => {
    if (!match) return;
    log.current?.querySelector('mark[aria-current="true"]')?.scrollIntoView({ block: 'center' });
    scrolled();
  }, [query, match?.id, match?.start]);

  useEffect(() => {
    window.addEventListener('resize', scrollToLatest);
    return () => window.removeEventListener('resize', scrollToLatest);
  }, []);

  useEffect(() => {
    function key(event: KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || event.altKey || (event.metaKey && event.ctrlKey)) return;
      const mod = event.metaKey || event.ctrlKey;
      const letter = event.key.toLowerCase();
      if (mod && !event.shiftKey && letter === 'f') {
        event.preventDefault();
        if (!event.repeat) beginSearch();
      } else if (!mod && event.key === 'Escape' && find) {
        event.preventDefault();
        closeSearch();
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
      <div className="chat-window-tools">
        <span className="chat-window-status" role="status" data-working={data.busy}>
          {data.busy ? 'Working' : 'Read only'}
        </span>
        <span className="chat-window-model"><bdi>{model}</bdi> · {mode}</span>
        {earlier && (
          <button type="button" className="button chat-window-latest" onClick={() => {
            closeSearch();
            follow.current = true;
            scrollToLatest();
          }}>
            <ArrowDown size={14} aria-hidden /> Jump to latest
          </button>
        )}
        <button type="button" className="find-button" onClick={beginSearch} title="Find in chat"
          aria-label="Find in chat" aria-keyshortcuts="Control+F Meta+F" aria-expanded={find}>
          <Search size={15} aria-hidden />
        </button>
        <button className="button" type="button" onClick={showWorkbench}>
          Show workbench<ArrowUpRight size={14} aria-hidden />
        </button>
      </div>
      {find && (
        <div role="search" className="chat-window-find">
          <Search className="find-bar-icon" size={15} aria-hidden />
          <input ref={field} className="find-input" aria-label="Find in chat" placeholder="Find in chat"
            value={query} maxLength={QUERY_LIMIT} autoComplete="off" spellCheck={false} onChange={(event) => {
              setQuery(event.currentTarget.value);
              setSelected(undefined);
            }} />
          <span className="find-status" role="status">
            {query && (matches.length ? (index + 1) + ' of ' + matches.length + (limited ? '+' : '') : 'No matches')}
          </span>
          <button type="button" className="find-button" aria-label="Previous match" disabled={!matches.length}
            onClick={() => step(-1)}><ArrowUp size={15} aria-hidden /></button>
          <button type="button" className="find-button" aria-label="Next match" disabled={!matches.length}
            onClick={() => step(1)}><ArrowDown size={15} aria-hidden /></button>
          <button type="button" className="find-button" aria-label="Close find" onClick={closeSearch}>
            <X size={15} aria-hidden />
          </button>
        </div>
      )}
      <div className="chat-window-log" role="region" aria-label="Chat transcript" ref={log}
        tabIndex={0} onScroll={scrolled}>
        <div className="chat-window-column">
          {data.truncated && <p className="chat-window-note">Earlier messages are available in the workbench.</p>}
          {!data.messages.length && (
            <div className="chat-window-empty">
              <MessagesSquare size={24} aria-hidden />
              <strong>{data.busy ? 'Waiting for a reply' : 'No messages yet'}</strong>
              <span>New messages from the workbench will appear here.</span>
            </div>
          )}
          {data.messages.map((message) => (
            <article className="chat-window-message" key={message.id} data-role={message.role}>
              <h2>{message.role === 'user' ? 'You' : 'Assistant'}</h2>
              <div className="chat-window-text">
                <MessageText message={message} marks={grouped.get(message.id)} selected={index} />
              </div>
              {message.clipped && <p className="chat-window-note">Full message available in the workbench.</p>}
            </article>
          ))}
        </div>
      </div>
    </>
  );
}

export function ChatWindow() {
  const identity = useRef<ChatIdentity | null>(null);
  const [attempt, retry] = useState(0);
  const [data, setData] = useState<ChatWindowSnapshot | null>();
  const [controlError, setControlError] = useState(false);
  const onError = useCallback(() => setControlError(true), []);

  useEffect(() => watchChatWindow(identity, setData), [attempt]);

  function showWorkbench() {
    setControlError(false);
    void chatWindowControl('workbench').catch(onError);
  }

  return (
    <div className="chat-window">
      <TitleBar title={data ? metadata(data.title) || 'Untitled chat' : 'Chat'} onError={onError} />
      {controlError && (
        <div className="display-settings-error" role="alert">
          Could not control this window. Try again or use the system window menu.
          <button type="button" className="button" onClick={() => setControlError(false)}>Dismiss</button>
        </div>
      )}
      {data ? <Transcript data={data} showWorkbench={showWorkbench} /> : data === undefined ? (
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
    </div>
  );
}
