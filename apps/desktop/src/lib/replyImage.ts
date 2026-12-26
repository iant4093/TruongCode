import { markdownImagePlan, type ImageDocument, type Picture } from './markdownImage';
import { relativeMediaPath } from './replyMedia';

interface Mention extends Picture {
  text: string;
}

/** Use the same signature, workspace path rules and per-block candidate
 * limit as explicit Markdown images. No project search or path guessing. */
export function replyImagePlan(owner: ImageDocument) {
  const entries: Mention[] = [];
  const plan = markdownImagePlan(owner);
  return {
    entries,
    add(text: string) {
      if (owner.path !== null || !/\.(?:png|jpe?g|webp)$/i.test(text)) return null;
      const path = relativeMediaPath(owner.workspace, text);
      if (!path) return null;
      const index = plan.add(path, '');
      if (index === null || plan.entries[index].path !== path) return null;
      return entries.push({ ...plan.entries[index], text }) - 1;
    },
  };
}

interface Row {
  item: Mention;
  source: HTMLElement;
  block: HTMLElement;
  root: HTMLElement;
  marker: number;
}

export interface ImageGroup {
  owner: ImageDocument;
  block: HTMLElement;
  rows: Row[];
}

const hidden = 'a,button,pre,del,[data-md-mermaid],[hidden],[inert],[aria-hidden="true"],details:not([open])';

function parent(source: HTMLElement) {
  // A table remains the scrollport. Controls outside it cannot change the
  // widths of its columns. The nearest list item owns all its paragraphs.
  return source.closest<HTMLElement>('li,table') ?? source.closest<HTMLElement>('p,h1,h2,h3,h4,h5,h6');
}

export function currentMention(row: Row) {
  const { item, source, block, root, marker } = row;
  return root.isConnected && root.contains(block) && source.dataset.mdImageMention === String(marker) &&
    source.matches('code[data-inline-file]') && !source.closest(hidden) &&
    !source.closest('[data-quote-ignore]') && source.textContent === item.text && parent(source) === block;
}

/** Explicit Markdown images anywhere in the mounted answer win over code.
 * Keep the first eight distinct remaining paths in prose order. Hidden or
 * collapsed parts contribute neither targets nor duplicate suppression. */
export function replyImageIndex() {
  interface Section { owner: ImageDocument; rows: Row[]; explicit: string[] }
  const sections = new Map<number, Section>();
  const listeners = new Set<() => void>();
  let snapshot: ImageGroup[] = [];
  function update() {
    const seen = new Set<string>();
    for (const section of sections.values()) for (const path of section.explicit) seen.add(path);
    const blocks = new Map<HTMLElement, ImageGroup>();
    let count = 0;
    for (const [, { owner, rows }] of [...sections].sort(([a], [b]) => a - b)) {
      for (const row of rows) {
        if (seen.has(row.item.path)) continue;
        seen.add(row.item.path);
        const { block } = row;
        const group = blocks.get(block);
        if (group) group.rows.push(row);
        else blocks.set(block, { owner, block, rows: [row] });
        if (++count === 8) break;
      }
      if (count === 8) break;
    }
    // Unrelated progress expansions must not retire an already loaded image.
    snapshot = [...blocks.values()].map(next => snapshot.find(old =>
      old.block === next.block && old.rows.length === next.rows.length &&
      old.rows.every((row, i) => row === next.rows[i])) ?? next);
    listeners.forEach(listener => listener());
  }
  return {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    snapshot: () => snapshot,
    bind(order: number, owner: ImageDocument, root: HTMLElement, entries: Mention[], pictures: Picture[]) {
      if (owner.path !== null) return;
      const nodes = [...root.querySelectorAll<HTMLElement>('[data-md-image-mention]')];
      const explicit = [...root.querySelectorAll<HTMLElement>('span[data-md-picture]')];
      if (nodes.length !== entries.length || nodes.some((node, i) => node.dataset.mdImageMention !== String(i)) ||
          explicit.length !== pictures.length || explicit.some((node, i) => node.dataset.mdPicture !== String(i))) return;
      const rows: Row[] = [];
      entries.forEach((item, i) => {
        const source = nodes[i];
        const block = parent(source);
        if (!block || !root.contains(block)) return;
        const row = { item, source, block, root, marker: i };
        if (currentMention(row)) rows.push(row);
      });
      const section = { owner, rows, explicit: pictures.flatMap((p, i) => explicit[i].closest(hidden) ? [] : [p.path]) };
      if (!section.rows.length && !section.explicit.length) return;
      sections.set(order, section);
      update();
      return () => {
        if (sections.get(order) === section) {
          sections.delete(order);
          update();
        }
      };
    },
  };
}
