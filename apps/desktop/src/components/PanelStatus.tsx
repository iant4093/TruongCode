import { useLayoutEffect, useRef, useState } from 'react';
import { preferredTerminalHeight } from '../lib/terminal';
import { useTerminalBounds } from '../lib/terminalHeight';

export function PanelStatus({ name, failed, retry, back }: {
  name: string;
  failed: boolean;
  retry: () => void;
  back?: () => void;
}) {
  return <div className="deferred-panel-status">
    {failed ? <>
      <span role="alert">Could not load {name}.</span>
      <button type="button" className="button" onClick={retry}>Retry</button>
    </> : <span role="status">Opening {name}…</span>}
    {back && <button type="button" className="button button-quiet" onClick={back}>
      {failed ? 'Back' : 'Cancel'}
    </button>}
  </div>;
}

export function TerminalStatus({ onClose, ...loading }: {
  failed: boolean;
  retry: () => void;
  onClose: () => void;
}) {
  const panel = useRef<HTMLElement>(null);
  const [preferred] = useState(() => preferredTerminalHeight());
  const { max } = useTerminalBounds(panel, true);
  const height = Math.min(max, preferred);
  // While xterm is loading, keep keystrokes out of the last chat input.
  useLayoutEffect(() => { panel.current?.focus({ preventScroll: true }); }, [loading.failed]);
  return <section className="terminal-panel terminal-placeholder" aria-label="Terminal"
    tabIndex={-1} ref={panel} style={{ height }} onKeyDown={(event) => {
      if (event.key !== 'Escape' || event.nativeEvent.isComposing) return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
    }}>
    <PanelStatus name="the terminal" {...loading} back={onClose} />
  </section>;
}
