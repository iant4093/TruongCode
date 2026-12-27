import { useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { formatRelativeTime } from '../lib/format';
import { sessionChipHint, sessionChipText, sessionChipToken, suspendChipHint } from '../lib/sessionChip';
import { sessionLinkLabel } from '../lib/sessionMentions';
import { SESSION_STATE_STORAGE_KEY } from '../lib/sessionState';
import { watchVisibility, windowVisible } from '../lib/visibility';

type Details = { title: string; hint: string; updated: number | null; running: boolean };
type Card = { anchor: HTMLButtonElement; session: string; title: string; status?: string };
const DWELL = 350;
const WARM = 450;

function visible(anchor: HTMLButtonElement, scroll: HTMLElement) {
  if (!windowVisible() || !document.hasFocus() || !scroll.contains(anchor) ||
      document.querySelector('[role="menu"],[aria-modal="true"]')) return false;
  const box = anchor.getBoundingClientRect();
  const viewport = scroll.getBoundingClientRect();
  const x = box.left + box.width / 2;
  const y = box.top + box.height / 2;
  return box.width > 0 && box.height > 0 && x >= Math.max(viewport.left, 0) && x < Math.min(viewport.right, innerWidth) &&
    y >= Math.max(viewport.top, 0) && y < Math.min(viewport.bottom, innerHeight) &&
    (!document.elementFromPoint || anchor.contains(document.elementFromPoint(x, y)));
}

// One delegated listener for both plain-text and Markdown chips. No component
// or timer per link, and no native session lookup for an unknown token.
export function SessionChipPreview({ scroll, read }: {
  scroll: RefObject<HTMLDivElement | null>;
  read: (id: string) => Details | undefined;
}) {
  const id = useId();
  const popup = useRef<HTMLDivElement>(null);
  const [card, setCard] = useState<Card | null>(null);

  useLayoutEffect(() => {
    const root = scroll.current;
    if (!root) return;
    let active: HTMLButtonElement | null = null;
    let focused = false;
    let shown = false;
    let warm = 0;
    let release: (() => void) | undefined;
    function dismiss() {
      release?.();
      release = undefined;
      active = null;
      warm = 0;
      if (shown) setCard(null);
      shown = false;
    }
    function leave(target: EventTarget | null, keyboard: boolean) {
      if (!active || focused !== keyboard || !(target instanceof Node) || !active.contains(target)) return;
      const transfer = shown;
      dismiss();
      if (transfer) warm = Date.now() + WARM;
    }

    function enter(target: EventTarget | null, keyboard: boolean) {
      const anchor = target instanceof Element ? target.closest<HTMLButtonElement>('button.session-link') : null;
      if (!anchor || !root || (anchor === active && focused === keyboard)) return;
      const immediate = shown || Date.now() < warm;
      dismiss();
      const token = sessionChipToken(anchor);
      const label = sessionChipText(anchor);
      if (!token || !label || !visible(anchor, root)) return;
      const details = read(token.id);
      if (!details || label.data !== sessionLinkLabel(token.id, details.title) || anchor.title !== details.hint) return;
      const restore = suspendChipHint(anchor, token);
      if (!restore) return;
      active = anchor;
      focused = keyboard;
      const described = anchor.getAttribute('aria-describedby');
      const description = described ? described + ' ' + id : id;
      const current = () => active === anchor && (!keyboard || document.activeElement === anchor) &&
        sessionChipToken(anchor) === token && sessionChipText(anchor) === label &&
        !anchor.hasAttribute('title') && sessionChipHint(anchor) === details.hint && visible(anchor, root);
      const open = () => {
        const latest = read(token.id);
        if (!latest || latest.title !== details.title || latest.hint !== details.hint || !current()) {
          dismiss();
          return;
        }
        shown = true;
        const age = latest.updated && latest.updated <= Date.now() ? formatRelativeTime(latest.updated) : undefined;
        anchor.setAttribute('aria-describedby', description);
        setCard({ anchor, session: token.id, title: latest.title,
          status: latest.running ? 'Running' : age ? 'Updated ' + age : undefined });
      };

      // Watch only this chip and its ancestors while it is in play. A recycled
      // node, a hidden turn or a disconnected transcript ends the preview.
      const observer = new MutationObserver(() => { if (!current()) dismiss(); });
      const options = { childList: true, attributes: true,
        attributeFilter: ['hidden', 'inert', 'aria-hidden', 'disabled', 'title', 'data-session-id', 'data-session-raw'] };
      observer.observe(anchor, { ...options, subtree: true, characterData: true });
      for (let node = anchor.parentElement; node; node = node.parentElement) observer.observe(node, options);
      const timer = immediate ? undefined : window.setTimeout(open, DWELL);
      release = () => {
        observer.disconnect();
        window.clearTimeout(timer);
        restore();
        if (anchor.getAttribute('aria-describedby') === description) {
          if (described === null) anchor.removeAttribute('aria-describedby');
          else anchor.setAttribute('aria-describedby', described);
        }
      };
      if (immediate) open();
    }

    const cancel = new AbortController();
    const options = { capture: true, signal: cancel.signal };
    root.addEventListener('pointerover', event => {
      if (event.pointerType !== 'touch' && !event.buttons) enter(event.target, false);
    }, options);
    root.addEventListener('pointerout', event => {
      if (!(event.relatedTarget instanceof Node && active?.contains(event.relatedTarget))) leave(event.target, false);
    }, options);
    root.addEventListener('focusin', event => {
      if (event.target instanceof HTMLButtonElement && event.target.matches(':focus-visible')) enter(event.target, true);
    }, options);
    root.addEventListener('focusout', event => leave(event.target, true), options);
    window.addEventListener('keydown', event => {
      if (shown && event.key === 'Escape' && !event.isComposing && event.keyCode !== 229 &&
          !event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        event.stopPropagation();
      }
      dismiss();
    }, options);
    for (const name of ['pointerdown', 'pointercancel', 'contextmenu', 'click', 'dragstart', 'wheel', 'scroll', 'resize']) {
      window.addEventListener(name, dismiss, options);
    }
    window.addEventListener('blur', dismiss, { signal: cancel.signal });
    window.addEventListener('storage', event => {
      if (event.key === null || event.key === SESSION_STATE_STORAGE_KEY) dismiss();
    }, options);
    const unwatch = watchVisibility(dismiss);
    return () => {
      cancel.abort();
      unwatch();
      dismiss();
    };
  }, [scroll, read, id]);

  useLayoutEffect(() => {
    const node = popup.current;
    if (!node || !card) return;
    const anchor = card.anchor.getBoundingClientRect();
    const box = node.getBoundingClientRect();
    const center = anchor.left + (anchor.width - box.width) / 2;
    node.style.left = Math.max(8, Math.min(center, innerWidth - box.width - 8)) + 'px';
    const top = anchor.top - 6 - box.height;
    node.style.top = Math.max(8, top >= 8 ? top : Math.min(anchor.bottom + 6, innerHeight - box.height - 8)) + 'px';
  }, [card]);

  if (!card) return null;
  return createPortal(
    <div ref={popup} className="session-chip-preview" id={id} role="tooltip">
      <strong dir="auto">{card.title}</strong>
      <div>
        {card.status && <span>{card.status}</span>}
        <code>{card.session.slice(0, 8)}…{card.session.slice(-4)}</code>
      </div>
    </div>, document.body,
  );
}
