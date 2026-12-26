// Generated MathML has a separate boundary from user Markdown. Rebuild
// only presentation nodes. Neither attributes nor markup cross via innerHTML.
const namespace = 'http://www.w3.org/1998/Math/MathML';
const elements = new Set([
  'semantics', 'mrow', 'mi', 'mn', 'mo', 'ms', 'mtext', 'mspace', 'mfrac', 'msqrt', 'mroot', 'msub',
  'msup', 'msubsup', 'mover', 'munder', 'munderover', 'mtable', 'mtr', 'mtd', 'mstyle', 'mpadded',
]);
const flags = new Set(['fence', 'stretchy', 'symmetric', 'separator', 'accent', 'accentunder', 'displaystyle',
  'movablelimits', 'largeop']);
const lengths = new Set(['lspace', 'rspace', 'width', 'height', 'depth', 'linethickness', 'rowspacing',
  'columnspacing', 'minsize', 'maxsize']);

function allowed(name: string, value: string) {
  if (value.length > 128) return false;
  if (flags.has(name)) return value === 'true' || value === 'false';
  if (lengths.has(name)) {
    return value.split(' ').every(item => /^-?(?:\d{1,2}(?:\.\d{1,20})?|\.\d{1,20})(?:em|ex|px|pt)?$/.test(item) &&
      Math.abs(parseFloat(item)) <= 12);
  }
  if (name === 'columnalign') return value.split(' ').every(item => /^(?:left|center|right)$/.test(item));
  if (name === 'scriptlevel') return /^[0-3]$/.test(value);
  if (name === 'mathvariant') return /^[a-z-]{1,32}$/.test(value);
  return false;
}

export function mathMarkup(markup: string, doc: Document, display: boolean): Element | null {
  if (!markup || markup.length > 65_536 || /<[\?!]/.test(markup)) return null;
  const outer = new DOMParser().parseFromString(markup, 'application/xml').documentElement;
  const input = outer.firstElementChild;
  if (outer.localName !== 'span' || outer.childElementCount !== 1 || !input ||
      input.localName !== 'math' || input.namespaceURI !== namespace) return null;

  let nodes = 768;
  let text = 4_096;
  function project(from: Element, depth: number): Element | null {
    if (depth > 40 || --nodes < 0 || from.namespaceURI !== namespace ||
        (depth && !elements.has(from.localName))) return null;
    const result = doc.createElementNS(namespace, from.localName);
    for (const attr of from.attributes) {
      if (!depth && (attr.name === 'xmlns' || attr.name === 'display')) continue;
      if (attr.namespaceURI || !allowed(attr.name, attr.value)) return null;
      result.setAttribute(attr.name, attr.value);
    }
    for (const child of from.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        const value = child.textContent ?? '';
        text -= value.length;
        if (text < 0 || /\p{Bidi_Control}/u.test(value)) return null;
        result.append(doc.createTextNode(value));
      } else if (child instanceof Element) {
        // The original expression is already available verbatim outside
        // the math tree. Never expose a second copy to Find or selection.
        if (from.localName === 'semantics' && child.localName === 'annotation') continue;
        const node = project(child, depth + 1);
        if (!node) return null;
        result.append(node);
      } else return null;
    }
    return result;
  }
  const math = project(input, 0);
  if (!math?.textContent?.trim()) return null;
  math.setAttribute('display', display ? 'block' : 'inline');
  return math;
}
