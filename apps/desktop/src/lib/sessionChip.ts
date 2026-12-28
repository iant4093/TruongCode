import type { KeyboardEvent, MouseEvent, PointerEvent } from 'react';
import { parseSessionMention, sessionLinkLabel, siblingSessionId } from './sessionMentions';

export type ChipToken = { id: string; raw: string; sibling?: (button: HTMLButtonElement) => boolean };
type Title = { owner: Element; node: Text; label: string };
type Binding = { token: ChipToken; title?: Title; hint?: string; label: string; tooltip: string; revision: symbol };
const bindings = new WeakMap<HTMLButtonElement, Binding>();

// Bind actions to the renderer's token. Repeated labels, altered data
// attributes and cloned markup must never reassign a chip to another chat.
export function bindSessionChip(button: HTMLButtonElement, token: ChipToken, label: string) {
  const id = token.sibling ? siblingSessionId(token.raw) : parseSessionMention(token.raw);
  if (id !== token.id || button.dataset.sessionId !== token.id ||
      button.dataset.sessionRaw !== token.raw) return;
  const binding = { token, title: renderedTitle(button, token.id, label), label, tooltip: button.title, revision: Symbol() };
  // WebKit's default Tab route can skip even a native button. An explicit
  // stop keeps trusted links in document order without trapping focus.
  button.tabIndex = 0;
  bindings.set(button, binding);
  return () => {
    if (bindings.get(button) !== binding) return;
    restoreHint(button, binding);
    bindings.delete(button);
  };
}

// Only the active preview can suppress the native tooltip. Keep the exact
// renderer-owned title available for link identity checks while it is open.
export function sessionChipHint(button: HTMLButtonElement) {
  return button.getAttribute('title') ?? bindings.get(button)?.hint ?? '';
}

function restoreHint(button: HTMLButtonElement, binding: Binding) {
  if (binding.hint === undefined) return;
  if (!button.hasAttribute('title') && button.textContent === binding.title?.label &&
      button.dataset.sessionId === binding.token.id && button.dataset.sessionRaw === binding.token.raw) {
    button.title = binding.hint;
  }
  delete binding.hint;
}

export function suspendChipHint(button: HTMLButtonElement, token: ChipToken) {
  const binding = bindings.get(button);
  if (!binding?.title || binding.token !== token || !button.title) return;
  binding.hint = button.title;
  button.removeAttribute('title');
  return () => { if (bindings.get(button) === binding) restoreHint(button, binding); };
}

function boundToken(button: HTMLButtonElement) {
  const binding = bindings.get(button);
  const token = binding?.token;
  return token && button.isConnected && !button.disabled && !button.closest('[inert],[hidden],[aria-hidden="true"]') &&
    button.textContent === binding.label && sessionChipHint(button) === binding.tooltip &&
    button.dataset.sessionId === token.id && button.dataset.sessionRaw === token.raw ? token : null;
}

export function sessionChipToken(button: HTMLButtonElement) {
  const token = boundToken(button);
  return token?.sibling && !token.sibling(button) ? null : token;
}

// A prompt button can survive a rename or a new owner between press and
// release. Keep only a revision and coordinates, never the original chat.
type Press = { revision: symbol; pointer?: { id: number; x: number; y: number; released: boolean } };
const presses = new WeakMap<HTMLButtonElement, Press>();

// A replacement label may inherit keyboard focus, never a press (including
// Space, whose native click happens on keyup) or an unverified title.
export function focusedSessionChip(button: HTMLButtonElement, token: ChipToken) {
  return button.matches(':focus-visible') && !presses.has(button) &&
    !!sessionChipText(button) && sessionChipToken(button) === token;
}

export function refocusSessionChip(button: HTMLButtonElement, token: ChipToken, label: string, title: string) {
  // Run before the replacement is bound. Focus itself shouldn't open a
  // preview, perform a history lookup, or replay a previous activation.
  if (bindings.has(button) || button.disabled || button.dataset.sessionId !== token.id ||
      button.dataset.sessionRaw !== token.raw || button.title !== title ||
      button.textContent !== label || !renderedTitle(button, token.id, label)) return;
  button.focus({ preventScroll: true });
}

function modified(event: MouseEvent | KeyboardEvent) {
  return event.ctrlKey || event.metaKey || event.altKey || event.shiftKey;
}

function gestureButton(event: PointerEvent | KeyboardEvent) {
  return event.target instanceof Element ? event.target.closest<HTMLButtonElement>('button.session-link') : null;
}

function trackPointer(event: PointerEvent) {
  if (event.type === 'pointermove' && !event.buttons) return;
  const button = gestureButton(event);
  if (!button) return;
  const press = presses.get(button)?.pointer;
  if (event.type === 'pointerdown') {
    presses.delete(button);
    const binding = bindings.get(button);
    if (binding && !modified(event) && event.button === 0 && event.isPrimary !== false) {
      presses.set(button, { revision: binding.revision,
        pointer: { id: event.pointerId, x: event.clientX, y: event.clientY, released: false } });
    }
    return;
  }
  if (!press || press.released || event.pointerId !== press.id) return;
  if (event.type === 'pointerout' && event.relatedTarget instanceof Node && button.contains(event.relatedTarget)) return;
  if (event.type === 'pointercancel' || event.type === 'pointerout' || modified(event) ||
      Math.hypot(event.clientX - press.x, event.clientY - press.y) > (event.pointerType === 'touch' ? 10 : 4)) {
    presses.delete(button);
  } else if (event.type === 'pointerup') {
    press.released = event.button === 0 && button.ownerDocument.getSelection()?.isCollapsed !== false;
  }
}

/** Delegate at the turn so a large reply doesn't install listeners per token. */
export const sessionChipGestures = {
  onPointerDownCapture: trackPointer,
  onPointerUpCapture: trackPointer,
  onPointerMoveCapture: trackPointer,
  onPointerCancelCapture: trackPointer,
  onPointerOutCapture: trackPointer,
  onKeyDownCapture(event: KeyboardEvent) {
    if (event.key !== 'Enter' && event.key !== ' ') return;
    const button = gestureButton(event);
    const binding = button && bindings.get(button);
    if (!binding) return;
    if (modified(event) || event.repeat || event.nativeEvent.isComposing || event.keyCode === 229) {
      event.preventDefault();
      return;
    }
    presses.set(button, { revision: binding.revision });
  },
};

export function activatedSessionChip(button: HTMLButtonElement, event: MouseEvent) {
  const press = presses.get(button);
  presses.delete(button);
  if (event.button !== 0 || modified(event)) return null;
  if (event.detail > 0 && (!press?.pointer?.released || button.ownerDocument.getSelection()?.isCollapsed === false)) return null;
  // Keyboard and accessibility tools can issue a zero-detail click without
  // any physical pointer events. Keep that native button behavior.
  if (press && press.revision !== bindings.get(button)?.revision) return null;
  return sessionChipToken(button);
}

// Only the bounded title that the renderer supplied and actually displayed.
// Never derive a match from a synthetic ID, accessible name or tooltip.
function renderedTitle(button: HTMLButtonElement, id: string, label: string): Title | undefined {
  const owner = button.closest('.turn-bubble, .turn-feed');
  const node = button.firstElementChild?.firstChild;
  if (!owner || !(node instanceof Text) || node.data !== label || label === sessionLinkLabel(id) ||
      label !== sessionLinkLabel(id, label) ||
      /@session:|[a-f\d]{8}-(?:[a-f\d]{4}-){3}[a-f\d]{12}/i.test(label)) return;
  return { owner, node, label };
}

export function sessionChipText(button: HTMLButtonElement) {
  const title = bindings.get(button)?.title;
  if (!title || !boundToken(button) || !button.matches('.session-link:is(.turn-session-link, .md-session-link)') ||
      button.childNodes.length !== 1 || button.closest('.turn-bubble, .turn-feed') !== title.owner) return;
  const span = title.node.parentElement;
  if (span?.parentElement !== button || !span.matches('span.session-link-label') || span.childNodes.length !== 1 ||
      title.node.data !== title.label || span.closest('a, [hidden], [aria-hidden="true"], [inert], .sr-only, :disabled')) return;
  return title.node;
}
