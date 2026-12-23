import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import {
  TERMINAL_LEADER_TIMEOUT_MS, terminalLeaderDecision, terminalLeaderHints,
  type TerminalLeaderConfig, type TerminalNavigation,
} from '../lib/terminalLeader';

interface Prefix {
  expires: number;
  field: HTMLTextAreaElement;
}

/** Capture only events targeting the exact input xterm owns. Normal and
 * double-tapped keys flow through xterm's usual encoding and PTY path. */
export function useTerminalLeader(
  config: TerminalLeaderConfig | undefined,
  terminalId: string | null,
  navigate: (action: TerminalNavigation) => void,
  unavailable: () => void,
  moveRegion?: (event: globalThis.KeyboardEvent) => boolean,
) {
  const [prefix, setPrefix] = useState<Prefix | null>(null);
  const current = useRef<Prefix | null>(null);
  const held = useRef('');
  const cancel = useCallback(() => {
    held.current = '';
    if (!current.current) return;
    current.current = null;
    setPrefix(null);
  }, []);

  // A new session, keymap, active PTY, modal, hidden panel, or busy workspace
  // invalidates the armed prefix before another keystroke can use it.
  useLayoutEffect(cancel, [cancel, config, terminalId]);
  useEffect(() => {
    if (!prefix) return;
    const timeout = window.setTimeout(() => {
      if (current.current === prefix) cancel();
    }, Math.max(0, prefix.expires - Date.now()));
    window.addEventListener('blur', cancel);
    document.addEventListener('visibilitychange', cancel);
    document.addEventListener('pointerdown', cancel, true);
    return () => {
      window.clearTimeout(timeout);
      window.removeEventListener('blur', cancel);
      document.removeEventListener('visibilitychange', cancel);
      document.removeEventListener('pointerdown', cancel, true);
    };
  }, [prefix, cancel]);

  function keyDown(event: KeyboardEvent<HTMLDivElement>, field: HTMLTextAreaElement | undefined) {
    if (!config || !terminalId || !field || field !== event.target || field !== document.activeElement ||
        !field.isConnected || field.closest('[inert], [aria-hidden="true"]') ||
        event.defaultPrevented || event.getModifierState('AltGraph')) {
      cancel();
      return;
    }
    const active = current.current;
    if (active && (active.field !== field || active.expires <= Date.now())) cancel();
    const decision = terminalLeaderDecision(event.nativeEvent, config.keymap, current.current !== null);
    const key = event.code || event.key;
    if (decision.kind === 'abort' || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
      cancel();
      return;
    }
    if (event.repeat && held.current === key) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (decision.kind === 'pass') return;
    if (!config.available() || decision.kind === 'sendKey') {
      cancel();
      return;
    }
    if (decision.kind === 'region') {
      cancel();
      if (!moveRegion?.(event.nativeEvent)) unavailable();
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (decision.kind === 'ignoreRepeat') return;
    if (decision.kind === 'arm') {
      current.current = { expires: Date.now() + TERMINAL_LEADER_TIMEOUT_MS, field };
      setPrefix(current.current);
      return;
    }
    cancel();
    held.current = key;
    if (decision.kind === 'navigate') navigate(decision.action);
    else if (decision.kind === 'unmatched') unavailable();
  }

  function keyUp(event: KeyboardEvent<HTMLDivElement>) {
    if ((event.code || event.key) === held.current) held.current = '';
  }

  const hint = prefix && config && terminalId ? (
    <div className="terminal-leader" role="status" aria-live="polite">
      <strong>Terminal leader</strong>
      {terminalLeaderHints(config.keymap, !!moveRegion).map(({ key, label }) => (
        <span key={label}><kbd>{key}</kbd> {label}</span>
      ))}
    </div>
  ) : null;
  return { keyDown, keyUp, cancel, hint };
}
