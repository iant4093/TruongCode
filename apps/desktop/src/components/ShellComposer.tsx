import { useEffect, useRef, useState } from 'react';
import { Play, Square, SquareTerminal } from 'lucide-react';
import { cancelSessionShell, runSessionShell } from '../contract';

interface Props {
  sessionId: string;
  workspace: string;
  focusSignal: number;
  locked: boolean;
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

// This composer is deliberately separate from the prompt, history, attachments
// and follow-up queue. Closing this view discards both command and output.
export function ShellComposer({ sessionId, workspace, focusSignal, locked, onExit }: Props) {
  const input = useRef<HTMLTextAreaElement>(null);
  const pending = useRef<string | null>(null);
  const [command, setCommand] = useState('');
  const [result, setResult] = useState<{ success: boolean; output: string } | null>(null);
  const [running, setRunning] = useState(false);
  const [stopping, setStopping] = useState(false);
  const tooLong = new TextEncoder().encode(command).length > 32_768;
  const invalid = tooLong || /[\p{Cc}\u2028\u2029]/u.test(command);
  const canRun = !locked && !running && !invalid && command.trim() !== '';

  useEffect(() => {
    input.current?.focus();
  }, [focusSignal]);

  useEffect(() => () => {
    // Leaving the originating chat discards any output and stops only our
    // request, never a subsequent AI turn or a command in another chat.
    const id = pending.current;
    pending.current = null;
    if (id) void cancelSessionShell(id).catch(() => {});
  }, []);

  async function run() {
    if (!canRun || pending.current) return;
    const id = crypto.randomUUID();
    pending.current = id;
    setRunning(true);
    setResult(null);
    setCommand('');
    input.current?.focus();
    try {
      const response = await runSessionShell(sessionId, workspace, command, id);
      if (pending.current === id) setResult(response);
    } catch (reason) {
      if (pending.current === id) {
        const output = typeof reason === 'string' && safeErrors.has(reason)
          ? reason : 'Could not run the command. Check the chat and shell permissions.';
        setResult({ success: false, output });
      }
    } finally {
      if (pending.current === id) {
        pending.current = null;
        setRunning(false);
        setStopping(false);
      }
    }
  }

  async function stop() {
    const id = pending.current;
    if (!id || stopping) return;
    setStopping(true);
    try {
      if (await cancelSessionShell(id)) return;
    } catch {
      // Keep Stop available if cancellation was not acknowledged.
    }
    if (pending.current === id) {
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
          onChange={(event) => setCommand(event.currentTarget.value)}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing || event.keyCode === 229) return;
            if (event.key === 'Enter') {
              event.preventDefault();
              if (!event.repeat && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) void run();
            } else if (event.key === 'Escape' || (running && event.ctrlKey && event.key === 'g')) {
              event.preventDefault();
              if (!event.repeat) {
                if (running) void stop();
                else onExit();
              }
            } else if (event.key === 'Backspace' && !command && !running && !event.repeat) {
              event.preventDefault();
              onExit();
            }
          }}
        />
        <div className="composer-toolbar">
          <span className="composer-toolbar-main">
            <SquareTerminal size={15} aria-hidden="true" />
            Local shell
            <span className="shell-hint">
              {tooLong ? 'Limit commands to 32 KiB.' : invalid ? 'Enter a single line without control characters.' : 'Excluded from chat history'}
            </span>
          </span>
          <div className="composer-actions">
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
