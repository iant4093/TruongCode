// Parse the small, non-executable language accepted in assistant UI fences.
// Only this vocabulary can pick a layout. Every other string is plain text.
const frames = ['row', 'col', 'box', 'screen', 'phone'] as const;
const parts = [
  ...frames, 'arrow', 'title', 'text', 'item', 'kv', 'say', 'tools',
  'from', 'toggle', 'button', 'field', 'chips', 'rule',
] as const;
export type UiKind = (typeof parts)[number];

export interface UiPart {
  kind: UiKind;
  key: string;
  label: string;
  tone: string;
  detail: string;
  children: UiPart[];
}

const containers = new Set<string>(frames);
const known = new Set<string>(parts);
const required = new Set<string>(['title', 'text', 'item', 'tools', 'from', 'chips', 'kv']);
const utf8 = new TextEncoder();
export const maxOutlineBytes = 64 * 1024;
export const maxOutlineItems = 120;
const maxLineBytes = 2048;
const maxFrames = 4;

function tonePrefix(text: string): [string, string] {
  const match = /^\{([^{}]{1,32})\}/u.exec(text);
  if (!match?.[1].trim() || utf8.encode(match[1]).length > 32) return ['', text];
  return [match[1].trim(), text.slice(match[0].length).trimStart()];
}

function parseLine(line: string): UiPart | null {
  const space = line.indexOf(' ');
  const name = space < 0 ? line : line.slice(0, space);
  if (!known.has(name)) return null;
  const kind = name as UiKind;
  let label = space < 0 ? '' : line.slice(space + 1).trimStart();
  let key = '';
  let tone = '';
  let detail = '';
  if (kind === 'say' || kind === 'kv') {
    const colon = kind === 'kv' ? label.indexOf(':') :
      label.endsWith(':') && !label.includes(': ') ? label.length - 1 : label.indexOf(': ');
    if (colon < 1) return null;
    key = label.slice(0, colon).trim();
    label = label.slice(colon + 1).trimStart();
    if (kind === 'say') {
      const tag = key.indexOf('{');
      if (tag >= 0) {
        const [how, rest] = tonePrefix(key.slice(tag));
        if (!how || rest) return null;
        key = key.slice(0, tag).trimEnd();
        tone = how;
      }
    }
    if (!key) return null;
  }
  if (kind !== 'say' && kind !== 'chips' && kind !== 'tools') {
    [tone, label] = tonePrefix(label);
    const dot = label.indexOf(' · ');
    if (dot >= 0) {
      detail = label.slice(dot + 3).trimStart();
      label = label.slice(0, dot).trimEnd();
    }
  }
  if (required.has(kind) && !label) return null;
  if (kind === 'toggle' && tone !== 'on' && tone !== 'off') return null;
  if ((kind === 'arrow' || kind === 'rule') && (tone || label || detail)) return null;
  const words = [key, label, detail].filter(Boolean).join(' ').split(/\s+/u, 33);
  if (words.length > 32) return null;
  return { kind, key, label, tone, detail, children: [] };
}

/** Both the stored and streaming views consume complete lines through this
 * parser. A null result invalidates the whole sketch, including its prefix. */
export class UiOutline {
  readonly roots: UiPart[] = [];
  private readonly parents: UiPart[] = [];
  private count = 0;
  private bytes = 0;

  push(line: string, separator: number): { part: UiPart; depth: number } | 'blank' | null {
    if (line.length > maxLineBytes || /[\p{Cc}\p{Bidi_Control}]/u.test(line)) return null;
    const length = utf8.encode(line).length;
    this.bytes += length + separator;
    if (length > maxLineBytes || this.bytes > maxOutlineBytes) return null;
    const content = line.trim();
    if (!content) return 'blank';
    const spaces = line.length - line.trimStart().length;
    const depth = spaces / 2;
    if (++this.count > maxOutlineItems || spaces % 2 !== 0 || depth > this.parents.length ||
        line.slice(0, spaces) !== ' '.repeat(spaces)) return null;
    const part = parseLine(content);
    if (!part || (depth >= maxFrames && containers.has(part.kind))) return null;
    this.parents.length = depth;
    const parent = this.parents[depth - 1];
    if (parent && !containers.has(parent.kind) &&
        !(parent.kind === 'say' && part.kind === 'tools')) return null;
    (parent?.children ?? this.roots).push(part);
    this.parents.push(part);
    return { part, depth };
  }
}

/** The caller keeps the original code on ambiguity. */
export function parseUiOutline(source: string): UiPart[] | null {
  if (source.length > maxOutlineBytes || utf8.encode(source).length > maxOutlineBytes) return null;
  const outline = new UiOutline();
  for (const line of source.split(/\r?\n/)) {
    if (!outline.push(line, 0)) return null;
  }
  return outline.roots.length ? outline.roots : null;
}
