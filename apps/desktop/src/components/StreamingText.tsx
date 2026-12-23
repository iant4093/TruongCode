import { memo, useLayoutEffect, useRef, useState, type ComponentProps } from 'react';
import { StreamingMarkdown } from '../lib/streamingMarkdown';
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

function selectionIn(root: HTMLElement) {
  const selection = root.ownerDocument.getSelection();
  if (!selection || selection.isCollapsed) return false;
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (selected(node as Text)) return true;
  }
  return false;
}

type Props = ComponentProps<typeof MarkdownView> & { streaming: boolean; run?: symbol };

/** React text children rewrite the growing text node, collapsing the user's
 * selection. Keep a live preview until the final Markdown can replace it. */
export const StreamingText = memo(function StreamingText({ streaming, run, ...markdown }: Props) {
  const { text, uiPreviews = false } = markdown;
  const root = useRef<HTMLDivElement>(null);
  const preview = useRef<StreamingMarkdown | null>(null);
  const [retain, setRetain] = useState(streaming);

  useLayoutEffect(() => {
    const el = root.current;
    if (!el) {
      preview.current = null;
      return;
    }
    // A correction or resync can replace a response wholesale. Never
    // transfer a selection to another passage based on offsets alone.
    let view = preview.current;
    if (!view || view.root !== el || view.uiPreviews !== uiPreviews || !view.append(text, run)) {
      view = preview.current = new StreamingMarkdown(el, uiPreviews);
      view.append(text, run);
    }
    if (streaming && !retain) setRetain(true);
    const advance = () => {
      if (streaming) return view.promote(selected);
      if (selectionIn(el)) return false;
      setRetain(false);
      return true;
    };
    if (advance()) return;
    const clear = () => el.ownerDocument.removeEventListener('selectionchange', release);
    const release = () => {
      if (advance()) clear();
    };
    el.ownerDocument.addEventListener('selectionchange', release);
    return clear;
  }, [streaming, retain, text, run, uiPreviews]);

  return streaming || retain
    ? <div ref={root} className="md-streaming" data-find-message-id={markdown.findMessageId} />
    : <MarkdownView {...markdown} />;
});
