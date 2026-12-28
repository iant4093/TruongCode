import { parseUiOutline, type UiPart } from './uiOutline';

// Only local names become classes. A model-supplied title, tag or value is
// always a text node, even when it resembles a URL, a session ID, or HTML.
function toneClass(value: string) {
  const tag = value.toLowerCase();
  if (/^(?:ok|yes|on)$|^(?:done|ship|merged|after|works|pass|fixed|live|landed|built)/.test(tag)) return 'good';
  if (/^(?:no|bugs?)$|^(?:risk|blocked|broken|fail|error|warning|danger|revert)/.test(tag)) return 'bad';
  if (/^(?:propos|hold|draft|plan|next|pending|waiting|todo|review|decide)/.test(tag)) return 'pending';
  if (/^(?:working|running|building|accent|primary|pick|recommended)/.test(tag)) return 'accent';
  return 'plain';
}

function span(parent: HTMLElement, name: string, text: string) {
  const node = parent.ownerDocument.createElement('span');
  node.className = name;
  node.textContent = text;
  parent.append(node);
  return node;
}

/** Draw a single, selectable sketch. In particular, parts named field,
 * button and toggle are plain illustrations with no keyboard or click actions. */
export function drawUiPreview(doc: Document, parts: UiPart[]) {
  const art = doc.createElement('div');
  art.className = 'ui-sketch';
  art.setAttribute('role', 'group');
  art.setAttribute('aria-label', 'Static user interface mockup');
  for (const part of parts) drawUiPart(art, part);
  return art;
}

export function drawUiPart(parent: HTMLElement, part: UiPart): HTMLElement {
  const doc = parent.ownerDocument;
  const { kind, key, label, tone, detail } = part;
  const node = doc.createElement('div');
  node.className = 'ui-part ui-' + kind;
  parent.append(node);
  if (kind === 'rule' || kind === 'arrow') {
    node.setAttribute('aria-hidden', 'true');
    return node;
  }
  if (kind === 'say' && key.toLowerCase() === 'you') node.classList.add('ui-own');
  if (kind === 'button' && tone === 'primary') node.classList.add('ui-primary');
  if (key) span(node, 'ui-key', key);
  if (tone && kind !== 'toggle' && kind !== 'button') {
    span(node, 'ui-tag ui-tag-' + toneClass(tone), tone);
  }
  if (kind === 'chips' || kind === 'tools') {
    // Keep comma-heavy input from growing a large DOM, without truncating it.
    const values = label.split(',', 33);
    if (values.length > 32 || values.some(value => !value.trim())) {
      span(node, 'ui-value', label);
    } else {
      for (const value of values) span(node, 'ui-chip', value.trim());
    }
  } else if (label || kind === 'field') {
    span(node, 'ui-value', label);
  }
  if (detail) span(node, 'ui-detail', detail);
  if (kind === 'toggle') span(node, 'ui-switch ui-switch-' + tone, tone === 'on' ? 'On' : 'Off');
  if (kind === 'button' && tone && tone !== 'primary') span(node, 'ui-tag', tone);
  for (const child of part.children) drawUiPart(node, child);
  // Labels and arrows also occupy a slot in the horizontal layout.
  if (kind === 'row' && node.childElementCount <= 4) node.dataset.shortRow = '';
  return node;
}

/** Enhance the sanitized code shell in place. The original unhighlighted
 * code remains the sole source of Copy, Wrap and the source view. */
export function enableUiPreviews(root: HTMLElement, sources: Set<number>) {
  const cleanups: (() => void)[] = [];
  const cards = root.querySelectorAll<HTMLElement>('.md-code[data-ui-outline]');
  for (let index = 0; index < Math.min(cards.length, 8); index++) {
    const card = cards[index];
    const pre = card.querySelector<HTMLPreElement>(':scope > pre');
    const header = card.querySelector<HTMLElement>(':scope > .md-code-head');
    const lang = header?.querySelector<HTMLElement>('.md-code-lang');
    const source = pre?.querySelector('code')?.textContent;
    if (!pre || !header || !lang || !source) continue;
    const parts = parseUiOutline(source);
    if (!parts) continue;
    const art = drawUiPreview(root.ownerDocument, parts);
    const toggle = root.ownerDocument.createElement('button');
    toggle.type = 'button';
    toggle.className = 'md-ui-toggle';
    const label = lang.textContent;
    lang.textContent = 'UI mockup';
    card.classList.add('md-ui');
    lang.after(toggle);
    pre.before(art);
    const update = (showSource: boolean) => {
      art.hidden = showSource;
      pre.hidden = !showSource;
      toggle.textContent = showSource ? 'Preview' : 'Source';
      toggle.setAttribute('aria-label', showSource ? 'Show UI mockup' : 'Show UI source');
    };
    update(sources.has(index));
    toggle.onclick = () => {
      if (!root.contains(card)) return;
      if (sources.has(index)) sources.delete(index);
      else sources.add(index);
      update(sources.has(index));
    };
    cleanups.push(() => {
      toggle.onclick = null;
      toggle.remove();
      art.remove();
      card.classList.remove('md-ui');
      lang.textContent = label;
      pre.hidden = false;
    });
  }
  return () => { for (const clean of cleanups) clean(); };
}
