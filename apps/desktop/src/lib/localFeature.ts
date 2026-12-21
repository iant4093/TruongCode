import { useLayoutEffect, useReducer, useState } from 'react';

/** Concurrent openings share one local import, and a rejection can be retried.
 * Only the code is shared. Each panel owns its own UI and effects. */
export function localFeature<T>(load: (attempt: number) => Promise<T>) {
  let attempt = 0;
  let ready: { component: T } | null = null;
  let pending: Promise<{ component: T }> | null = null;
  const request = () => {
    if (ready) return Promise.resolve(ready);
    if (!pending) {
      pending = load(attempt++).then((component) => {
        ready = { component };
        return ready;
      }).finally(() => { pending = null; });
    }
    return pending;
  };
  return {
    current: () => ready,
    load: request,
    // Only the first attempt is speculative. A failed load stays idle
    // until the user explicitly opens the feature or selects Retry.
    preload() {
      if (attempt === 0) void request().catch(() => undefined);
    },
  };
}

/** Keep a loaded panel mounted when hidden. A cancelled first opening cannot
 * mount it late or run its effects. Discarded renders never start imports. */
export function useLocalFeature<T>(feature: ReturnType<typeof localFeature<T>>, requested = true) {
  const [attempt, retry] = useReducer((value: number) => value + 1, 0);
  const [failed, setFailed] = useState(false);
  const [ready, setReady] = useState(() => requested ? feature.current() : null);
  useLayoutEffect(() => {
    if (ready || !requested) return;
    const cached = feature.current();
    if (cached) {
      setReady(cached);
      return;
    }
    let stale = false;
    setFailed(false);
    void feature.load().then(
      (value) => { if (!stale) setReady(value); },
      () => { if (!stale) setFailed(true); },
    );
    return () => { stale = true; };
  }, [feature, requested, ready, attempt]);
  return { Component: ready?.component, failed, retry };
}
