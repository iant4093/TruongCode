import { RotateCcw, X } from 'lucide-react';
import { useEffect, useRef, type MouseEvent } from 'react';

/** Only a count reaches this surface. The regular tray displays names and
 * thumbnails after an explicit restore, with the current model's checks. */
export function ParkedAttachments({ count, quotes = 0, excerpts = false, resolve }: {
  count: number;
  quotes?: number;
  excerpts?: boolean;
  resolve: (restore: boolean) => void;
}) {
  const press = useRef<HTMLButtonElement | null>(null);
  useEffect(() => {
    const clear = () => { press.current = null; };
    window.addEventListener('blur', clear);
    document.addEventListener('visibilitychange', clear);
    return () => {
      window.removeEventListener('blur', clear);
      document.removeEventListener('visibilitychange', clear);
    };
  }, []);
  function action(event: MouseEvent<HTMLButtonElement>, restore: boolean) {
    const target = event.currentTarget;
    const armed = press.current === target;
    press.current = null;
    if (event.defaultPrevented || event.button || event.detail > 1 || event.ctrlKey || event.altKey ||
        event.shiftKey || event.metaKey || !target.isConnected || target.closest('[hidden], [inert], [aria-hidden="true"]') ||
        (event.detail ? !armed : target !== document.activeElement)) return;
    resolve(restore);
  }
  const kind = quotes ? (count ? 'attachments and quotes' : 'quotes') : 'attachments';
  const label = [
    count ? count === 1 ? '1 unsent attachment' : count + ' unsent attachments' : '',
    quotes ? quotes === 1 ? '1 unsent quote' : quotes + ' unsent quotes' : '',
  ].filter(Boolean).join(' · ');
  return <div className="composer-recovery parked-attachments"
    onPointerDown={event => {
      press.current = event.button === 0 && event.isPrimary && !event.ctrlKey && !event.altKey &&
        !event.metaKey && !event.shiftKey && event.target instanceof Element ? event.target.closest('button') : null;
    }}
    onPointerCancel={() => { press.current = null; }}
    onKeyDown={event => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      event.stopPropagation();
      if (event.repeat || event.ctrlKey || event.altKey || event.shiftKey || event.metaKey ||
          event.nativeEvent.isComposing || event.keyCode === 229) event.preventDefault();
    }}>
    <div role="status">
      <strong>{label}</strong>
      <span className="muted">{excerpts ? 'This window only. Restore to check the quoted text.'
        : 'This window only. Restore before editing.'}</span>
    </div>
    <button type="button" className="button" aria-label={'Restore unsent ' + kind}
      onClick={event => action(event, true)}>
      <RotateCcw size={13} aria-hidden="true" /> Restore
    </button>
    <button type="button" className="icon-button" aria-label={'Discard unsent ' + kind}
      title={'Discard unsent ' + kind} onClick={event => action(event, false)}>
      <X size={14} aria-hidden="true" />
    </button>
  </div>;
}
