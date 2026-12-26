import { useState } from 'react';
import {
  cancelWorkspaceFileSearch, searchWorkspaceFiles,
  type FileSearchRequest, type WorkspaceFileMatch,
} from '../contract';
import { searchConsumerId } from './searchConsumer';

interface Search {
  workspace?: string;
  query: string;
  limit: number;
  delay: number;
  lookup?: (query: string, limit: number) => Promise<WorkspaceFileMatch[]>;
  /** Recheck eligibility after the debounce, before allocating a native slot. */
  current?: () => boolean;
  result: (files: WorkspaceFileMatch[]) => void;
  error: (reason: unknown) => void;
}

/** Each mounted surface has its own sequence. Allocate only at dispatch,
 * so a debounced input, local search or cancelled timer consumes no slot. */
export function useWorkspaceFileSearch() {
  const [schedule] = useState(() => {
    let consumer: string | undefined;
    let sequence = 0;
    return ({ workspace, query, limit, delay, lookup, current, result, error }: Search) => {
      let disposed = false;
      let pending: FileSearchRequest | undefined;
      const timer = window.setTimeout(async () => {
        if (disposed) return;
        try {
          if (current && !current()) return result([]);
          let files: WorkspaceFileMatch[];
          if (lookup) files = await lookup(query, limit);
          else if (workspace === undefined) files = await searchWorkspaceFiles(query, limit);
          else if (!workspace.trim()) files = [];
          else {
            consumer ??= searchConsumerId();
            pending = { consumer, sequence: ++sequence };
            files = await searchWorkspaceFiles(query, limit, { expectedWorkspace: workspace, request: pending });
          }
          pending = undefined;
          if (!disposed) result(files);
        } catch (reason) {
          pending = undefined;
          if (!disposed) error(reason);
        }
      }, delay);
      return () => {
        disposed = true;
        window.clearTimeout(timer);
        if (pending) void cancelWorkspaceFileSearch(pending).catch(() => {});
      };
    };
  });
  return schedule;
}
