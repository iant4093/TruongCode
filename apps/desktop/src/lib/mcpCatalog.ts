import type { McpCatalogChangeKind } from '../contract';

/**
 * Coalesce list-changed bursts in a fixed window. A second notification while
 * reading requests one follow-up. Continuous notifications cannot starve the
 * first read, and a slow read never fans out into multiple concurrent scans.
 */
function coalescedRead(read: () => Promise<void>) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let dirty = false;
  let reading = false;
  let disposed = false;

  function schedule() {
    if (disposed) return;
    dirty = true;
    if (reading || timer !== undefined) return;
    timer = setTimeout(async () => {
      timer = undefined;
      dirty = false;
      reading = true;
      try {
        await read();
      } finally {
        reading = false;
        if (dirty) schedule();
      }
    }, 50);
  }

  return {
    schedule,
    dispose() {
      disposed = true;
      clearTimeout(timer);
    },
  };
}

/** These reads handle their own errors and recheck ownership on delivery. */
export function mcpCatalogRefresh(
  readPrompts: () => Promise<void>,
  readOverview: () => Promise<void>,
) {
  const prompts = coalescedRead(readPrompts);
  const overview = coalescedRead(readOverview);
  return {
    changed(change: McpCatalogChangeKind) {
      // Content updates and subscriptions don't change the counts or slash menu.
      if (change === 'resource_updated' || change === 'subscriptions') return;
      if (change === 'prompts') prompts.schedule();
      overview.schedule();
    },
    reconnected: prompts.schedule,
    dispose() {
      prompts.dispose();
      overview.dispose();
    },
  };
}
