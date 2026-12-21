import { memo, useLayoutEffect, useRef, useState, type ComponentProps } from 'react';
import { MarkdownView } from './MarkdownView';

function selected(node: Text) {
  const selection = node.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed || !node.length) return false;
  for (let index = 0; index < selection.rangeCount; index++) {
    const range = selection.getRangeAt(index);
    if (range.collapsed || (range.endContainer === node && range.endOffset === 0) ||
        (range.startContainer === node && range.startOffset === node.length)) continue;
    if (range.intersectsNode(node)) return true;
  }
  return false;
}

type Props = ComponentProps<typeof MarkdownView> & { streaming: boolean };

/** Keep the growing response literal. Updating React text children rewrites
 * the entire text node, collapsing the user's selection on every delta. */
export const StreamingText = memo(function StreamingText({ streaming, ...markdown }: Props) {
  const { text } = markdown;
  const root = useRef<HTMLDivElement>(null);
  const [retain, setRetain] = useState(streaming);

  useLayoutEffect(() => {
    const el = root.current;
    if (!el) return;
    const prior = el.firstChild;
    let node: Text;
    if (prior instanceof Text && !prior.nextSibling && text.startsWith(prior.data)) {
      node = prior;
      if (text.length > node.length) node.appendData(text.slice(node.length));
    } else {
      // A correction or resync can replace a response wholesale. Never
      // transfer a selection to another passage based on offsets alone.
      node = el.ownerDocument.createTextNode(text);
      el.replaceChildren(node);
    }
    if (streaming) {
      if (!retain) setRetain(true);
      return;
    }
    if (!selected(node)) {
      setRetain(false);
      return;
    }
    // Only a selection touching this response can postpone settlement.
    // Copy, quoting, tools and other responses stay independently usable.
    const release = () => {
      if (!selected(node)) setRetain(false);
    };
    el.ownerDocument.addEventListener('selectionchange', release);
    return () => el.ownerDocument.removeEventListener('selectionchange', release);
  }, [streaming, retain, text]);

  return streaming || retain
    ? <div ref={root} className="md-streaming" />
    : <MarkdownView {...markdown} />;
});
