// T96 — load the curated terminal shell list from the host.
//
// Shared by Settings → Preferences (shell select + loading/error/Retry) and
// the terminal panel (availability-aware `Default` fallback for new tabs).
// The payload is defensively sanitized; a failed lookup resolves to `shells:
// null` with `error` set so the terminal still opens with the default shell.

import { useCallback, useEffect, useState } from 'react';
import { listTerminalShells, type TerminalShellInfo } from '../contract';
import { sanitizeTerminalShells } from './terminalSettings';

/** A lookup that never settles must not block new terminals indefinitely. */
export const TERMINAL_SHELL_LIST_TIMEOUT_MS = 4000;

export interface TerminalShellsState {
  /**
   * Sanitized allowlisted rows, or `null` while loading / after an error or
   * timeout (meaning availability is unknown; `effectiveTerminalShell` then
   * falls back to Default so new terminals still open).
   */
  shells: TerminalShellInfo[] | null;
  loading: boolean;
  /** Clean inline error text, or null when the latest load succeeded. */
  error: string | null;
  /** Retry the lookup (ignored while a load is already in flight). */
  retry: () => void;
}

function shellListErrorText(reason: unknown): string {
  if (typeof reason === 'string') {
    const trimmed = reason.trim();
    if (trimmed.length > 0) return trimmed;
  }
  if (reason instanceof Error) {
    const trimmed = reason.message.trim();
    if (trimmed.length > 0) return trimmed;
  }
  return 'Could not load terminal shells.';
}

export function useTerminalShells(): TerminalShellsState {
  const [shells, setShells] = useState<TerminalShellInfo[] | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);
    const timer = setTimeout(() => {
      if (cancelled) return;
      cancelled = true;
      setShells(null);
      setError('Loading terminal shells timed out.');
      setLoading(false);
    }, TERMINAL_SHELL_LIST_TIMEOUT_MS);
    let request: Promise<TerminalShellInfo[]>;
    try {
      request = listTerminalShells();
    } catch (reason) {
      clearTimeout(timer);
      if (!cancelled) {
        setShells(null);
        setError(shellListErrorText(reason));
        setLoading(false);
      }
      return () => {
        cancelled = true;
      };
    }
    request
      .then((raw) => {
        clearTimeout(timer);
        if (cancelled) return;
        setShells(sanitizeTerminalShells(raw));
        setError(null);
      })
      .catch((reason: unknown) => {
        clearTimeout(timer);
        if (cancelled) return;
        setShells(null);
        setError(shellListErrorText(reason));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [attempt]);

  const retry = useCallback(() => {
    setAttempt((value) => value + 1);
  }, []);

  return { shells, loading, error, retry };
}
