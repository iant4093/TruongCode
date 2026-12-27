import { parseSessionMention, sessionLinkLabel, siblingSessionId } from './sessionMentions';

export type ChipToken = { id: string; raw: string; sibling?: (button: HTMLButtonElement) => boolean };
type Title = { owner: Element; node: Text; label: string };
const bindings = new WeakMap<HTMLButtonElement, { token: ChipToken; title?: Title }>();

// Bind actions to the renderer's token. Repeated labels, altered data
// attributes and cloned markup must never reassign a chip to another chat.
export function bindSessionChip(button: HTMLButtonElement, token: ChipToken, label: string) {
  const id = token.sibling ? siblingSessionId(token.raw) : parseSessionMention(token.raw);
  if (id !== token.id || button.dataset.sessionId !== token.id ||
      button.dataset.sessionRaw !== token.raw) return;
  const binding = { token, title: renderedTitle(button, token.id, label) };
  bindings.set(button, binding);
  return () => { if (bindings.get(button) === binding) bindings.delete(button); };
}

function boundToken(button: HTMLButtonElement) {
  const token = bindings.get(button)?.token;
  return token && button.isConnected && !button.disabled && !button.closest('[inert],[hidden]') &&
    button.dataset.sessionId === token.id && button.dataset.sessionRaw === token.raw ? token : null;
}

export function sessionChipToken(button: HTMLButtonElement) {
  const token = boundToken(button);
  return token?.sibling && !token.sibling(button) ? null : token;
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
