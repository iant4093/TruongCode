import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { History, Play, Square, SquareTerminal } from 'lucide-react';
import { PromptHistory } from './PromptHistory';
import { rememberCommand } from '../lib/shellHistory';
import { matchesFixedStopTurn, resolveKeymapAction, type EffectiveKeymap } from '../lib/keymap';
import { cancelSessionShell, runSessionShell } from '../contract';

interface Props {
  sessionId: string;
  workspace: string;
  focusSignal: number;
  locked: boolean;
  denial?: string;
  keymap: EffectiveKeymap;
  sessionFindOpen?: boolean;
  onExit: () => void;
}

// Only display known static messages. IPC failures may include the command.
const safeErrors = new Set([
  'Shell permission denied.',
  'Shell command cancelled.',
  'Shell command timed out.',
  'Shell request timed out.',
  'Use the environment variable instead of typing a saved secret.',
  'The active agent does not expose the shell tool.',
  'The session directory is unavailable. Reset it before running a command.',
  'Reload the active agent before running a command.',
]);

// This composer owns its own short-lived recall list. Closing the shell
// discards commands and output. Nothing enters the chat's prompt history.
export function ShellComposer({ sessionId, workspace, focusSignal, locked, denial, keymap, onExit, sessionFindOpen }: Props) {
  const input = useRef<HTMLTextAreaElement>(null);
  const pending = useRef<{ id: string; cancelled: boolean } | null>(null);
  const [draft, setDraft] = useState('');
  const [history, setHistory] = useState<readonly string[]>([]);
  const [cursor, setCursor] = useState<number | null>(null);
  const [search, setSearch] = useState<number | null>(null);
  const command = cursor === null ? draft : history[cursor] ?? '';
  const draftCaret = useRef(0);
  const caret = useRef<number | null>(null);
  const composing = useRef(false);
  const [result, setResult] = useState<{ success: boolean; output: string } | null>(null);
  const [running, setRunning] = useState(false);
  const [stopping, setStopping] = useState(false);
  const tooLong = new TextEncoder().encode(command).length > 32_768;
  const invalid = tooLong || /[\p{Cc}\u2028\u2029]/u.test(command);
  const canSearch = !locked && !running && history.length > 0 && !draft && cursor === null;
  const searching = canSearch && search === focusSignal;
  const canRun = !locked && !searching && !running && !invalid && command.trim() !== '';
  const lastDenial = useRef(denial);

  useLayoutEffect(() => {
    if (locked) setCursor(null);
    if (!searching) setSearch(null);
    if (denial === lastDenial.current) return;
    lastDenial.current = denial;
    pending.current = null;
    setHistory([]);
    setCursor(null);
    setRunning(false);
    setStopping(false);
    setResult({ success: false, output: 'Shell permission denied.' });
  }, [denial, locked, searching]);

  useLayoutEffect(() => {
    const field = input.current;
    if (caret.current !== null && field && field === document.activeElement) {
      field.setSelectionRange(caret.current, caret.current);
    }
    caret.current = null;
  });

  function browse(next: number | null) {
    if (cursor === null) draftCaret.current = input.current?.selectionStart ?? 0;
    caret.current = next === null ? draftCaret.current : history[next].length;
    setCursor(next);
  }

  function closeSearch(value: string | null, focus: boolean) {
    setSearch(null);
    const field = input.current;
    if (!searching || !field?.isConnected || field.value || field.closest('[inert]') ||
        document.querySelector('[aria-modal="true"], [role="menu"]')) return;
    if (value && history.includes(value)) {
      setDraft(value);
      caret.current = value.length;
    }
    if (focus) field.focus({ preventScroll: true });
  }

  function recall(event: KeyboardEvent<HTMLTextAreaElement>) {
    const field = event.currentTarget;
    if (locked || running || !history.length || event.metaKey || event.ctrlKey || event.altKey ||
        document.activeElement !== field || field.selectionStart !== field.selectionEnd ||
        field.value !== command || field.closest('[inert]') || invalid ||
        document.querySelector('[aria-modal="true"], [role="menu"]') ||
        resolveKeymapAction(event.nativeEvent, keymap, keymap.isMac)) return;
    if (event.shiftKey) {
      if (event.key !== 'ArrowUp' || event.repeat || !canSearch) return;
      setSearch(focusSignal);
    } else if (event.key === 'ArrowUp') {
      browse(Math.min((cursor ?? -1) + 1, history.length - 1));
    } else if (cursor !== null) {
      browse(cursor > 0 ? cursor - 1 : null);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }

  useEffect(() => {
    input.current?.focus();
  }, [focusSignal]);

  useLayoutEffect(() => () => {
    // Leaving the originating chat discards any output and stops only our
    // request, never a subsequent AI turn or a command in another chat.
    const ticket = pending.current;
    pending.current = null;
    if (ticket) void cancelSessionShell(ticket.id).catch(() => {});
  }, []);

  async function run() {
    if (!canRun || pending.current) return;
    const ticket = { id: crypto.randomUUID(), cancelled: false };
    pending.current = ticket;
    setRunning(true);
    setResult(null);
    if (cursor !== null) browse(null);
    else setDraft('');
    input.current?.focus();
    try {
      const response = await runSessionShell(sessionId, workspace, command, ticket.id);
      if (pending.current !== ticket || ticket.cancelled) return;
      setResult(response);
      if (response.success === true) setHistory((current) => rememberCommand(current, command));
    } catch (reason) {
      if (pending.current === ticket) {
        // A revoked permission or an unavailable agent invalidates recall.
        if (reason !== 'Shell command cancelled.' && reason !== 'Shell command timed out.') setHistory([]);
        const output = typeof reason === 'string' && safeErrors.has(reason)
          ? reason : 'Could not run the command. Check the chat and shell permissions.';
        setResult({ success: false, output });
      }
    } finally {
      if (pending.current === ticket) {
        pending.current = null;
        setRunning(false);
        setStopping(false);
      }
    }
  }

  async function stop() {
    const ticket = pending.current;
    if (!ticket || stopping) return;
    ticket.cancelled = true;
    setStopping(true);
    try {
      if (await cancelSessionShell(ticket.id)) return;
    } catch {
      // Keep Stop available if cancellation was not acknowledged.
    }
    if (pending.current === ticket) {
      ticket.cancelled = false;
      setStopping(false);
      setResult({ success: false, output: 'Could not confirm cancellation. Try Stop again.' });
    }
  }

  return (
    <div className="composer-wrap">
      <div className="composer-card shell-composer">
        {result && (
          <pre role="status" className="shell-output" aria-label="Local command output">
            {result.success ? null : 'Command failed\n'}{result.output || 'No output'}
          </pre>
        )}
        <textarea
          ref={input}
          aria-label="Local shell command"
          className="composer-input"
          spellCheck={false}
          autoCorrect="off"
          autoCapitalize="off"
          autoComplete="off"
          placeholder={running ? 'Running command…' : 'Run a command in this chat’s directory'}
          readOnly={running}
          value={command}
          onChange={(event) => {
            setDraft(event.currentTarget.value);
            setCursor(null);
          }}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onKeyDown={(event) => {
            if (event.defaultPrevented) return;
            if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
              event.stopPropagation();
              return;
            }
            if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
              recall(event);
            } else if (event.key === 'Enter') {
              event.preventDefault();
              if (!event.repeat && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) void run();
            } else if (event.key === 'Escape' || (running && !sessionFindOpen && !event.getModifierState('AltGraph') &&
                matchesFixedStopTurn(event.nativeEvent, keymap.isMac))) {
              event.preventDefault();
              if (!event.repeat) {
                if (running) void stop();
                else if (cursor !== null) browse(null);
                else onExit();
              }
            } else if (event.key === 'Backspace' && !command && !running && !event.repeat) {
              event.preventDefault();
              onExit();
            }
          }}
        />
        {searching && <PromptHistory shell entries={history} editor={input} keymap={keymap}
          sessionFindOpen={sessionFindOpen} onClose={closeSearch} />}
        <div className="composer-toolbar">
          <span className="composer-toolbar-main">
            <SquareTerminal size={15} aria-hidden="true" />
            Local shell
            <span className="shell-hint">
              {tooLong ? 'Limit commands to 32 KiB.' : invalid ? 'Enter a single line without control characters.' : 'Excluded from chat history'}
            </span>
          </span>
          <div className="composer-actions">
            {history.length > 0 && (
              <button type="button" className="button shell-history-trigger"
                aria-label="Search recent shell commands" aria-expanded={searching} aria-keyshortcuts="Shift+ArrowUp"
                title={command ? 'Empty the command field to search' : 'Recent development and inspection commands in this shell only (Shift+↑)'}
                disabled={!canSearch || searching} onClick={() => setSearch(focusSignal)}>
                <History size={14} aria-hidden="true" />
              </button>
            )}
            <button type="button" className="button" disabled={running} onClick={onExit}>
              Back to chat
            </button>
            {running ? (
              <button type="button" className="button button-primary" disabled={stopping} onClick={() => void stop()}>
                <Square size={13} aria-hidden="true" /> {stopping ? 'Stopping…' : 'Stop'}
              </button>
            ) : (
              <button type="button" className="button button-primary" disabled={!canRun} onClick={() => void run()}>
                <Play size={13} aria-hidden="true" /> Run
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
