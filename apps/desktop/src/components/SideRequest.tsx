import { useRef } from 'react';
import type { AsidePreview } from '../contract';
import { formatDuration } from '../lib/format';
import { usePreviewSelection } from '../lib/previewSelection';

export interface SideRequestInfo {
  model: string;
  elapsed: number | null;
  afterLookup: boolean;
}

function clock() {
  try {
    const value = performance.now();
    if (Number.isFinite(value) && value >= 0 && value <= Number.MAX_SAFE_INTEGER) return value;
  } catch { /* An unavailable timer must never prevent an approved request. */ }
  return null;
}

// Time only the approved model call. A separate read and its manual
// review finish before the next request starts.
export function startSideRequest({ model, lookups }: AsidePreview) {
  const afterLookup = !!lookups?.sources.length;
  const start = clock();
  return (): SideRequestInfo => {
    const end = clock();
    return { model, afterLookup, elapsed: start !== null && end !== null && end > start ? end - start : null };
  };
}

function duration(ms: number) {
  if (ms < 1) return '<1ms';
  // Carry rounding at the minute boundary, including 1m 59.9s.
  return formatDuration(ms >= 59_950 ? Math.round(ms / 1000) * 1000 : Math.round(ms));
}

export function SideRequest({ info, current }: { info: SideRequestInfo; current: () => boolean }) {
  const node = useRef<HTMLElement>(null);
  const timing = info.elapsed === null ? '' :
    ` · ${info.afterLookup ? 'Final request' : 'Request'} ${duration(info.elapsed)}`;
  const selection = usePreviewSelection(node, info,
    () => current() && node.current?.textContent === info.model + timing, { keyboard: 'review' });
  return (
    <small ref={node} className="aside-request" tabIndex={-1} onContextMenu={selection.context}>
      <bdi>{info.model}</bdi>{timing}
    </small>
  );
}
