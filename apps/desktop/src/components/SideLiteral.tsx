import { useMemo, useRef, type RefObject } from 'react';
import { usePreviewSelection } from '../lib/previewSelection';

interface Props {
  text: string;
  label: string;
  current: () => boolean;
  ref?: RefObject<HTMLPreElement | null>;
  primary?: boolean;
  dir?: 'ltr';
}

/** Preserve a single text node for the caller's exact review checks. The
 * selection menu must not borrow text from another step or the main chat. */
export function SideLiteral({ text, label, current, ref, primary, dir }: Props) {
  const own = useRef<HTMLPreElement>(null);
  const region = ref ?? own;
  const owner = useMemo(() => ({}), [text, label, primary]);
  const ready = () => {
    const node = region.current;
    return current() && !!node && node.childNodes.length === 1 &&
      node.firstChild instanceof Text && node.firstChild.data === text;
  };
  const selection = usePreviewSelection(region, owner, ready, {
    keyboard: 'review', focusContainer: primary ? '.aside-body' : undefined,
  });
  return (
    <pre ref={region} dir={dir} role="region" aria-label={label} tabIndex={0}
      onContextMenu={selection.context}>{text}</pre>
  );
}
