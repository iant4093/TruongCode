import { useLayoutEffect, useMemo, useSyncExternalStore } from 'react';
import { currentMention, type ImageGroup, type replyImageIndex } from '../lib/replyImage';
import type { ImageDocument } from '../lib/markdownImage';
import { MarkdownImages } from './MarkdownImage';

/** Keep generated controls separate from selectable code, headings and
 * tables. All target paths stay in the verified plan, never in a DOM slot. */
function Group({ group }: { group: ImageGroup }) {
  const { region, pictures, owner } = useMemo(() => {
    const { rows, block } = group;
    const panel = block.ownerDocument.createElement('span');
    panel.className = 'reply-images';
    panel.dataset.quoteIgnore = 'true';
    panel.setAttribute('role', 'group');
    panel.setAttribute('aria-label', 'Images mentioned here');
    const slots = rows.map((_, i) => {
      const node = panel.appendChild(panel.ownerDocument.createElement('span'));
      node.dataset.replyPicture = String(i);
      return node;
    });
    const owner: ImageDocument = {
      ...group.owner,
      current(anchor) {
        const index = slots.findIndex(slot => anchor && slot.contains(anchor));
        if (index < 0 || slots[index].parentElement !== panel || !currentMention(rows[index])) return false;
        const attached = block.tagName === 'LI' ? panel.parentElement === block : block.nextElementSibling === panel;
        return attached && group.owner.current(anchor);
      },
    };
    return { region: { current: panel }, pictures: rows.map(row => row.item), owner };
  }, [group]);

  useLayoutEffect(() => {
    const { block } = group;
    const panel = region.current;
    if (block.tagName === 'LI') block.insertBefore(panel, block.querySelector(':scope > :is(ul,ol)'));
    else block.after(panel);
    return () => panel.remove();
  }, [group, region]);
  return <MarkdownImages region={region} owner={owner} pictures={pictures} inline />;
}

export function ReplyImages({ index }: { index: ReturnType<typeof replyImageIndex> }) {
  const groups = useSyncExternalStore(index.subscribe, index.snapshot, index.snapshot);
  return groups.map(group => <Group key={group.rows[0].item.path} group={group} />);
}
