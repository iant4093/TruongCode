import { CircleHelp, Loader2, ShieldQuestion, TriangleAlert } from 'lucide-react';
import { tabActivityLabel, type TabView } from '../lib/tabs';

/** One status mark per tab. A waiting turn is still stoppable, but should
 * look different from a turn making progress. No request content here. */
export function SessionTabStatus({ tab, layout }: { tab: TabView; layout: 'top' | 'side' }) {
  const label = tabActivityLabel(tab);
  if (!label) return null;
  const marker = tab.busy ? (tab.stopping ? undefined : tab.waiting) : tab.failed ? 'failed' : undefined;
  if (marker) {
    const Icon = marker === 'failed' ? TriangleAlert : marker === 'approval' ? ShieldQuestion : CircleHelp;
    return (
      <span className="session-tab-status" data-tab-status={marker}
        role="img" aria-label={label} title={label}>
        <Icon size={13} strokeWidth={2.25} aria-hidden="true" />
      </span>
    );
  }
  const prefix = layout === 'top' ? 'top-tab' : 'session-tab';
  return (
    <span role="img" aria-label={label} title={label}
      className={tab.busy ? prefix + '-busy' + (tab.stopping ? ' is-stopping' : '') :
        'tab-unread-dot ' + prefix + '-unread'}
      data-testid={'tab-' + (tab.busy ? 'busy-' : 'unread-') + tab.sessionId}>
      {tab.busy && layout === 'side' && <Loader2 size={11} className="spin" aria-hidden="true" />}
    </span>
  );
}
